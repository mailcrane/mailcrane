//! The deep-nesting guard (#1266). ammonia slows down sharply on very deep
//! nesting, so before it parses a message a linear scan estimates how deep
//! html5ever will nest it. The scan follows html5ever's tree builder for a
//! fragment in a `<div>` closely enough to stay an upper bound: where it
//! simplifies, it keeps elements open that html5ever may close, never the
//! other way round.
//!
//! What it follows:
//! - the tokenizer: comments, bogus comments, CDATA in SVG and MathML, quoted
//!   attribute values, full tag names (so `<div:x>` isn't a `div`), and the
//!   raw text of `script`, `style`, `textarea` and the like up to their own
//!   closing tag, with the script escape states;
//! - the tree builder: which elements stay open, which closing tags close
//!   what and past what (special elements and scopes), the implied closes
//!   (`<p>`, `<li>`, `<dd>`, `<option>`, ruby), the table modes, `<template>`,
//!   `</form>`, and SVG and MathML with their integration points;
//! - the list of active formatting elements: a `<b>` that a closer pops past
//!   still counts, since html5ever opens it again (unbounded when the
//!   attributes differ), until `</b>` removes it or a cell, caption,
//!   template or object around it closes.
//!
//! Where it errs high: the adoption agency with a special element inside the
//! formatting element (everything stays open), Noah's Ark (ignored), a
//! `</form>` that removes a form from the middle (still counted), foster
//! parenting (counted as nesting), formatting elements an adoption pops
//! (counted open and pending at once), a link `<a>` takes off the list while
//! it stays open (counted, inert, until a closer pops below it), the clone a
//! link's adoption agency leaves above 8 special elements (the old `<a>`
//! stays open and on the list in its place, with dead forms and inert
//! specials counted among the 8, and Noah's Ark ignored, so identical
//! `<a>`s pile up), a copy opened again under special elements that a closer
//! adopts (what sits above the last special stays counted but inert, and the
//! copy stays pending, #1645), copies the link took with it (still
//! counted), and a form
//! closed over copies opened again (counted until a closer pops below it).
//! Snippets mixing these, such as
//! `<a><select></a><a><form><input></form><span><form>` repeated, can grow
//! the estimate a few levels per repeat while html5ever stays shallow: that
//! falls back to plain text, never the other way.

use std::collections::hash_map::RandomState;
use std::collections::{BinaryHeap, HashMap};
use std::hash::BuildHasher;
use std::ops::ControlFlow;

type Flow = ControlFlow<()>;

/// What the sanitiser may spend on a message before it falls back to plain
/// text. Each limit is explained where `sanitize.rs` sets it.
pub(super) struct Budget {
    /// The deepest nesting.
    pub(super) depth: usize,
    /// The most work of each class: see [`Work`] (#1530, #2162).
    pub(super) work: Work,
    /// The most attributes on one tag (#1533).
    pub(super) attrs_per_tag: usize,
    /// The most escape work: see [`Depth::escapes`] (#1534). A `u64`, as
    /// it's a product of two sizes.
    pub(super) escapes: u64,
}

/// What the sanitiser spends on a message beside its depth, in classes
/// that run at different speeds, so each has its own cap (#2162): one
/// cap for all of them had to let the cheapest class through for real mail
/// and so let the dearest run 4 to 7 times past the time it was set for.
/// Each is a sum of small numbers per tag, per text or per byte, so the
/// scan that adds them up stays linear.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(super) struct Work {
    /// The estimated open depth at each tag where html5ever may walk the
    /// stack of open elements, at each text inside an open `<a>` (the
    /// link pass walks its frames there) (#1530, #2162), and at each
    /// character token of text, the levels html5ever's reconstruct may walk
    /// there (#2170). A tag the scan can't place is
    /// charged as a walker.
    pub(super) walk: usize,
    /// The formatting elements html5ever opens again, [`STEPS_PER_COPY`]
    /// a unit of [`weight`] (#1531).
    pub(super) copies: usize,
    /// The attribute names html5ever's tokenizer compares, a step for
    /// [`ATTR_PAIRS_PER_STEP`] pairs (#1533).
    pub(super) attr_pairs: usize,
    /// The tags the scan reads as markup, or may: what any tag costs, a
    /// stack walk or not (#2162), in units of a `<br>`: a `<table>` start
    /// tag and any tag in an open link count two (#2166).
    pub(super) tags: usize,
}

impl Work {
    /// No cap on any class.
    pub(super) const UNLIMITED: Self = Self {
        walk: usize::MAX,
        copies: usize::MAX,
        attr_pairs: usize::MAX,
        tags: usize::MAX,
    };

    /// Whether any class is over its cap in `max`.
    fn over(&self, max: &Self) -> bool {
        self.walk > max.walk
            || self.copies > max.copies
            || self.attr_pairs > max.attr_pairs
            || self.tags > max.tags
    }
}

/// How many attribute pairs html5ever compares for one step of
/// [`Work::attr_pairs`]. Its tokenizer checks each new attribute's name against
/// every earlier one on the same tag (`finish_attribute` in html5ever 0.40's
/// `tokenizer/mod.rs`), so a tag with `n` attributes costs `n(n-1)/2` name
/// comparisons. One comparison of two interned names takes about 0.6 ns in a
/// release build on a desktop (100,000 attributes: 3.1 s), and a step about
/// 6 to 7 ns (24 tags of 2,000 attributes, 6,000,000 steps: 38 to 45 ms,
/// #2162), so 8 pairs make a step. Real tags have a few
/// attributes and add nothing; a message of many tags each just under
/// [`Budget::attrs_per_tag`] is charged for them, so the cap on one tag
/// isn't a cap per byte of input that a long message multiplies (#1533).
const ATTR_PAIRS_PER_STEP: usize = 8;

/// Whether html5ever would nest `html` deeper than `max`, by the estimate.
#[cfg(test)]
pub(super) fn too_deep(html: &str, max: usize) -> bool {
    too_deep_or_costly(html, max, usize::MAX)
}

/// [`over_budget`] with only the depth and the walk work limited.
#[cfg(test)]
pub(super) fn too_deep_or_costly(html: &str, max_depth: usize, max_walk: usize) -> bool {
    over_budget(
        html,
        &Budget {
            depth: max_depth,
            work: Work {
                walk: max_walk,
                ..Work::UNLIMITED
            },
            attrs_per_tag: usize::MAX,
            escapes: u64::MAX,
        },
    )
}

/// Whether html5ever would nest `html` deeper than `budget.depth`, by the
/// estimate, or the sanitiser would do more than `budget.work` of some
/// class of [`Work`] on it (#1530, #2162), or more than `budget.escapes` of
/// escape work (#1534), or a tag has more than `budget.attrs_per_tag`
/// attributes (#1533).
///
/// The walk work is the estimated open depth summed over the start and end
/// tags the scan reads as markup where html5ever may walk the stack: what
/// walks over it at such a tag (ammonia's tree builder, the link pass)
/// costs about that much. Beside it come the formatting elements html5ever
/// opens again at each point where it reconstructs them (#1531), the
/// attribute comparisons of tags with many attributes (#1533), and the
/// tags themselves (#2162). Tags in raw text, scripts, styles and comments
/// aren't read as tags, so they add nothing. A constant number of additions
/// per tag or per byte, so the scan stays linear.
pub(super) fn over_budget(html: &str, budget: &Budget) -> bool {
    // The estimate counts elements; a text leaf under the deepest one adds
    // a level.
    let mut depth = Depth::new(budget.depth.saturating_sub(1));
    depth.max_work = budget.work;
    depth.max_attrs = budget.attrs_per_tag;
    depth.max_escapes = budget.escapes;
    // The peak too: an end tag that makes html5ever insert an element
    // records its depth without stopping the scan. The work and the escape
    // work too: charges made between tags are checked at the next tag, or
    // here at the end.
    depth.scan(html).is_break() || depth.peak > depth.max || depth.over()
}

/// What [`over_budget`] counts on `html`, with nothing capped.
#[cfg(test)]
fn unlimited(html: &str) -> Depth {
    let mut depth = Depth::new(usize::MAX);
    let _ = depth.scan(html);
    depth
}

/// The deepest the estimate gets on `html`.
#[cfg(test)]
pub(super) fn estimate(html: &str) -> usize {
    unlimited(html).peak
}

/// Each class of [`Work`] [`over_budget`] counts on `html`.
#[cfg(test)]
pub(super) fn work_classes(html: &str) -> Work {
    unlimited(html).work
}

/// The work [`over_budget`] counts on `html` before #2162 split it into
/// classes: the walks, the copies and the attribute pairs, summed.
#[cfg(test)]
pub(super) fn work(html: &str) -> usize {
    let work = work_classes(html);
    work.walk
        .saturating_add(work.copies)
        .saturating_add(work.attr_pairs)
}

/// The walk work [`over_budget`] counts on `html` (#2162).
#[cfg(test)]
pub(super) fn walk_work(html: &str) -> usize {
    work_classes(html).walk
}

/// The attribute-pair work [`over_budget`] counts on `html` (#2162).
#[cfg(test)]
pub(super) fn attr_pair_work(html: &str) -> usize {
    work_classes(html).attr_pairs
}

/// The escape work [`over_budget`] counts on `html`.
#[cfg(test)]
pub(super) fn escape_work(html: &str) -> u64 {
    unlimited(html).escapes()
}

/// The most attributes [`over_budget`] sees on one tag of `html`.
#[cfg(test)]
pub(super) fn most_attrs(html: &str) -> usize {
    unlimited(html).most_attrs
}

/// Text that html5ever keeps as one text node or one attribute value, as
/// far as the scan follows it, for the escape work (#1534).
#[derive(Clone, Copy, Default)]
struct Run {
    /// Bytes that make the serialiser stop and look again: `&` (a
    /// character reference or a literal ampersand) and `0xC2` (the first
    /// byte of U+0080 to U+00BF, `&nbsp;` among them).
    escapes: usize,
    /// Its length in the tree, at most: the input's, with 3 bytes for each
    /// NUL, which html5ever turns into U+FFFD in attribute values and
    /// RCDATA.
    bytes: usize,
}

impl Run {
    fn of(text: &[u8]) -> Self {
        let mut run = Self::default();
        run.add(text);
        run
    }

    fn add(&mut self, text: &[u8]) {
        let nuls = text.iter().filter(|&&b| b == 0).count();
        self.escapes = self.escapes.saturating_add(escapes_in(text));
        self.bytes = self
            .bytes
            .saturating_add(text.len())
            .saturating_add(nuls.saturating_mul(2));
    }

    /// What serialising it costs, at most: every stop scans on to the end.
    fn cost(self) -> u64 {
        let escapes = u64::try_from(self.escapes).unwrap_or(u64::MAX);
        let bytes = u64::try_from(self.bytes).unwrap_or(u64::MAX);
        escapes.saturating_mul(bytes)
    }
}

/// The bytes of `text` that start an escape point: see [`Run::escapes`].
fn escapes_in(text: &[u8]) -> usize {
    text.iter().filter(|&&b| b == b'&' || b == 0xC2).count()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ns {
    Html,
    Svg,
    Math,
}

/// Where html5ever reads start tags inside SVG and MathML by the HTML rules.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ip {
    None,
    /// `mi`, `mo`, `mn`, `ms`, `mtext`: a MathML text integration point.
    Text,
    /// `foreignObject`, `desc`, `title` in SVG.
    Html,
    /// `annotation-xml` with an HTML `encoding`.
    AnnotationHtml,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Body,
    Table,
    TableBody,
    Row,
    Cell,
    Caption,
    ColumnGroup,
    Template,
}

/// The key of an element no tag names: the scan splits tag names at
/// spaces, so none holds one.
const UNNAMED: &str = " unnamed";

/// The most special elements a closer looks at to count the live ones above
/// a copy of a formatting element (#1645): a bound, so a run of dead forms
/// can't make each closer slow.
const SPECIALS_LOOKED_AT: usize = 32;

/// Classes of open elements, each with a stack of where they are.
const SPECIAL: usize = 0;
const SCOPE: usize = 1;
const BUTTON_SCOPE: usize = 2;
const LIST_SCOPE: usize = 3;
const TABLE_SCOPE: usize = 4;
/// Special elements other than `address`, `div` and `p`: they stop the walk
/// that `<li>`, `<dd>` and `<dt>` make for an element to close.
const EXTRA_SPECIAL: usize = 5;
const HEADING: usize = 6;
const CELL: usize = 7;
/// The table elements and `template`, which set the insertion mode.
const CONTEXT: usize = 8;
const HTML: usize = 9;
/// html5ever's formatting elements: while one is open, a reconstruct point
/// walks the stack down to it (#2162).
const FORMATTING: usize = 10;
const CLASSES: usize = 11;

/// html5ever's special elements (`special_tag`).
fn special(name: &str) -> bool {
    matches!(
        name,
        "address"
            | "applet"
            | "area"
            | "article"
            | "aside"
            | "base"
            | "basefont"
            | "bgsound"
            | "blockquote"
            | "body"
            | "br"
            | "button"
            | "caption"
            | "center"
            | "col"
            | "colgroup"
            | "dd"
            | "details"
            | "dir"
            | "div"
            | "dl"
            | "dt"
            | "embed"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "frame"
            | "frameset"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "head"
            | "header"
            | "hgroup"
            | "hr"
            | "html"
            | "iframe"
            | "img"
            | "input"
            | "isindex"
            | "li"
            | "link"
            | "listing"
            | "main"
            | "marquee"
            | "menu"
            | "meta"
            | "nav"
            | "noembed"
            | "noframes"
            | "noscript"
            | "object"
            | "ol"
            | "p"
            | "param"
            | "plaintext"
            | "pre"
            | "script"
            | "section"
            | "select"
            | "source"
            | "style"
            | "summary"
            | "table"
            | "tbody"
            | "td"
            | "template"
            | "textarea"
            | "tfoot"
            | "th"
            | "thead"
            | "title"
            | "tr"
            | "track"
            | "ul"
            | "wbr"
            | "xmp"
    )
}

/// Elements html5ever inserts without pushing: each ends the text node
/// before it, for the escape work (#1534).
fn void(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "basefont"
            | "bgsound"
            | "br"
            | "embed"
            | "hr"
            | "image"
            | "img"
            | "input"
            | "keygen"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

/// Phrasing elements html5ever handles by "any other start tag" and "any
/// other end tag" in body: a start tag adds the element after
/// reconstructing, an end tag walks down from the current node to it or to
/// a special element. Only these, the void elements but `hr` and `input`
/// (and `img` with a form open), and the formatting elements but `a` and
/// `nobr` can skip the walk charge (#2162): a name not here is charged as
/// a walker.
fn inline(name: &str) -> bool {
    matches!(
        name,
        "abbr"
            | "bdi"
            | "bdo"
            | "cite"
            | "data"
            | "del"
            | "dfn"
            | "ins"
            | "kbd"
            | "label"
            | "mark"
            | "q"
            | "samp"
            | "span"
            | "sub"
            | "sup"
            | "time"
            | "var"
    )
}

fn heading(name: &str) -> bool {
    matches!(name, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}

/// html5ever's formatting elements, which the list of active formatting
/// elements reopens.
fn formatting(name: &str) -> bool {
    matches!(
        name,
        "a" | "b"
            | "big"
            | "code"
            | "em"
            | "font"
            | "i"
            | "nobr"
            | "s"
            | "small"
            | "strike"
            | "strong"
            | "tt"
            | "u"
    )
}

/// Elements that put a marker on the list of active formatting elements.
fn marker(name: &str) -> bool {
    matches!(
        name,
        "applet" | "caption" | "marquee" | "object" | "td" | "template" | "th"
    )
}

/// Start tags that make html5ever leave SVG or MathML (`font` only with
/// `color`, `face` or `size`, which [`Tag::font`] says).
fn breakout(name: &str, tag: &Tag) -> bool {
    matches!(
        name,
        "b" | "big"
            | "blockquote"
            | "body"
            | "br"
            | "center"
            | "code"
            | "dd"
            | "div"
            | "dl"
            | "dt"
            | "em"
            | "embed"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "head"
            | "hr"
            | "i"
            | "img"
            | "li"
            | "listing"
            | "menu"
            | "meta"
            | "nobr"
            | "ol"
            | "p"
            | "pre"
            | "ruby"
            | "s"
            | "small"
            | "span"
            | "strong"
            | "strike"
            | "sub"
            | "sup"
            | "table"
            | "tt"
            | "u"
            | "ul"
            | "var"
    ) || (name == "font" && tag.font)
}

/// The elements that generating implied end tags closes.
fn implied_end(name: &str) -> bool {
    matches!(
        name,
        "dd" | "dt" | "li" | "option" | "optgroup" | "p" | "rb" | "rp" | "rt" | "rtc"
    )
}

fn html_classes(name: &str) -> u16 {
    let mut mask = 1 << HTML;
    if formatting(name) {
        mask |= 1 << FORMATTING;
    }
    if special(name) {
        mask |= 1 << SPECIAL;
        if !matches!(name, "address" | "div" | "p") {
            mask |= 1 << EXTRA_SPECIAL;
        }
    }
    if matches!(
        name,
        "applet"
            | "caption"
            | "html"
            | "table"
            | "td"
            | "th"
            | "marquee"
            | "object"
            | "select"
            | "template"
    ) {
        mask |= 1 << SCOPE | 1 << BUTTON_SCOPE | 1 << LIST_SCOPE;
    }
    match name {
        "button" => mask |= 1 << BUTTON_SCOPE,
        "ol" | "ul" => mask |= 1 << LIST_SCOPE,
        _ => {}
    }
    if matches!(name, "table" | "template") {
        mask |= 1 << TABLE_SCOPE;
    }
    if heading(name) {
        mask |= 1 << HEADING;
    }
    if matches!(name, "td" | "th") {
        mask |= 1 << CELL;
    }
    if matches!(
        name,
        "caption"
            | "colgroup"
            | "table"
            | "tbody"
            | "td"
            | "template"
            | "tfoot"
            | "th"
            | "thead"
            | "tr"
    ) {
        mask |= 1 << CONTEXT;
    }
    mask
}

/// What [`tag_end`] reads from a tag besides where it ends.
#[derive(Default)]
struct Tag {
    /// Just past the `>`.
    end: usize,
    self_closing: bool,
    /// A `color`, `face` or `size` attribute, which makes `<font>` leave SVG
    /// and MathML.
    font: bool,
    /// The first `encoding` attribute is `text/html` or
    /// `application/xhtml+xml`, which makes `annotation-xml` an integration
    /// point.
    html_encoding: bool,
    /// The first `type` attribute is `hidden`, which keeps a table's
    /// `<input>` out of the in-body rules.
    hidden: bool,
    /// How many attributes it has, duplicates included (#1533).
    attrs: usize,
    /// The bytes of its attribute names and values: what html5ever copies
    /// with each formatting element it opens again (#1531).
    bytes: usize,
    /// The escape work of its attribute values, each its own run (#1534).
    value_cost: u64,
    /// Its attributes, in any order: see [`attr_sig`].
    sig: u64,
}

/// What the scan reads as text after the element it just opened.
#[derive(Clone, Copy)]
enum Text {
    /// Raw text or RCDATA, up to the element's own closing tag.
    Raw,
    /// Script data, with its escape states.
    Script,
    /// `<plaintext>`: everything to the end.
    Plain,
}

struct Elem {
    /// The name, lower case, with `^` in front for SVG and MathML elements.
    key: String,
    ns: Ns,
    ip: Ip,
    /// The [`Depth::seq`] it was opened at.
    seq: u64,
    /// For a formatting element on the list: the segment it's in, as its
    /// place in [`Depth::segments`] and its id.
    entry: Option<(usize, u64)>,
    /// A form `</form>` removed from the middle of the stack: still counted,
    /// but nothing sees it.
    dead: bool,
    /// Its attribute count and bytes: html5ever's copies carry the
    /// attributes.
    attrs: usize,
    bytes: usize,
    /// The escape work of its attribute values, which each copy serialises
    /// again.
    value_cost: u64,
    /// Its attributes, for the Noah's Ark clause: see [`attr_sig`].
    sig: u64,
}

impl Elem {
    fn is_html(&self, name: &str) -> bool {
        self.ns == Ns::Html && self.key == name
    }
}

/// Formatting elements between two markers.
struct Segment {
    id: u64,
    /// Where in the stack it starts: just above its marker.
    start: usize,
    /// Formatting elements popped while still on the list, which html5ever
    /// may open again: by name, (opened, popped) [`Depth::seq`]s, the
    /// [`weight`] and value escape work charged for it and its
    /// [`attr_sig`].
    pending: HashMap<String, BinaryHeap<Pending>>,
    count: usize,
    /// The [`weight`]s of the pending elements summed: what opening them all
    /// again costs (#1531).
    weight: usize,
    /// The escape work of their attribute values summed: what serialising
    /// the copies again costs.
    escapes: u64,
    /// How many pending elements of each name and attributes are charged.
    /// html5ever keeps at most [`NOAHS_ARK`] of them on the list (the Noah's
    /// Ark clause), which the model doesn't follow: past that, an element
    /// is pending at no weight, so a tag left open in every paragraph
    /// doesn't cost the square of their count.
    ark: HashMap<(String, u64), usize>,
}

/// A pending formatting element: (opened, popped) [`Depth::seq`]s, the
/// [`weight`] charged, the [`attr_sig`] and the value escape work charged.
type Pending = (u64, u64, usize, u64, u64);

/// Most entries of one name and attributes that html5ever keeps on the list
/// of active formatting elements after a marker.
const NOAHS_ARK: usize = 3;

/// A signature of one attribute, summed over a tag's attributes so their
/// order doesn't matter, as html5ever compares them for the Noah's Ark
/// clause. The keys are random for each process, so a sender can't make two
/// different tags collide; a reference html5ever decodes counts as
/// different, which errs high.
fn attr_sig(name: &[u8], value: &[u8]) -> u64 {
    static KEYS: std::sync::OnceLock<RandomState> = std::sync::OnceLock::new();
    let keys = KEYS.get_or_init(RandomState::new);
    keys.hash_one((name.to_ascii_lowercase(), value))
}

/// What html5ever's reconstruct point does for one formatting element it
/// opens again: a new element, and a copy of each attribute with its name
/// and value (#1531).
fn weight(attrs: usize, bytes: usize) -> usize {
    attrs
        .saturating_add(1)
        .saturating_add(bytes / BYTES_PER_COPY)
}

/// Attribute bytes that weigh as much as one more copy. Each byte is
/// copied into ammonia's tree, cleaned, serialised and read again by the
/// passes after it, a few nanoseconds in all where a unit of [`weight`]
/// is about 0.5 us: 64 errs high, and a `style` of a few hundred bytes on
/// a `<font>` opened again in each paragraph still weighs a few units.
const BYTES_PER_COPY: usize = 64;

/// Steps of [`Depth::work`] for one unit of [`weight`]. Each copy is a new
/// node in ammonia's tree that it then cleans and serialises, and the
/// passes after it read: 500 `<b x=N>` opened again in each of 10,000
/// paragraphs (5,000,000 copies of an element and an attribute) took
/// 5.3 s in a release build on a desktop, about 0.5 us a unit, where a step
/// of the work budget is about 8 ns.
const STEPS_PER_COPY: usize = 64;

impl Segment {
    fn new(id: u64, start: usize) -> Self {
        Self {
            id,
            start,
            pending: HashMap::new(),
            count: 0,
            weight: 0,
            escapes: 0,
            ark: HashMap::new(),
        }
    }

    /// Puts a popped formatting element on the pending list, charged its
    /// [`weight`] unless [`NOAHS_ARK`] of the same are charged already.
    fn add_pending(&mut self, elem: &Elem, popped: u64) {
        let charged = self.ark.entry((elem.key.clone(), elem.sig)).or_default();
        let (w, e) = if *charged < NOAHS_ARK {
            *charged = charged.saturating_add(1);
            (weight(elem.attrs, elem.bytes), elem.value_cost)
        } else {
            (0, 0)
        };
        self.pending
            .entry(elem.key.clone())
            .or_default()
            .push((elem.seq, popped, w, elem.sig, e));
        self.count = self.count.saturating_add(1);
        self.weight = self.weight.saturating_add(w);
        self.escapes = self.escapes.saturating_add(e);
    }

    /// Takes the latest pending element named `name` off the list.
    fn take_pending(&mut self, name: &str) {
        let Some((_, _, w, sig, e)) = self.pending.get_mut(name).and_then(BinaryHeap::pop) else {
            return;
        };
        self.count = self.count.saturating_sub(1);
        self.weight = self.weight.saturating_sub(w);
        self.escapes = self.escapes.saturating_sub(e);
        if w > 0 {
            if let Some(charged) = self.ark.get_mut(&(name.to_owned(), sig)) {
                *charged = charged.saturating_sub(1);
            }
        }
    }
}

/// What [`Depth::adopt`] did.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Adoption {
    /// What the model follows, or nothing.
    Done,
    /// It stopped after 8 rounds, leaving a clone of `name` on the stack and
    /// the list: the model leaves an open `name` open, named and on the list
    /// in the clone's place, and a copy opened again pending. Also what a
    /// copy's adoption gives when the model can't tell whether it stopped
    /// (#1645 review): the copy stays pending.
    Cloned,
    /// A copy opened again under special elements went off the stack and
    /// the list, with what sat above the last special (counted but inert,
    /// #1645).
    CopyClosed,
}

/// html5ever's stack of open elements and list of active formatting
/// elements, as far as the estimate follows them. Every step is amortised
/// constant or logarithmic time (the inert ranges and the heaps of
/// pending and inert entries), so the scan stays near linear in the input.
struct Depth {
    max: usize,
    peak: usize,
    /// The most of each class of [`Depth::work`] before the scan stops.
    max_work: Work,
    /// The work of each class so far (#1530, #1531, #1533, #2162).
    work: Work,
    /// The most attributes on one tag before the scan stops (#1533).
    max_attrs: usize,
    /// The most attributes seen on one tag.
    most_attrs: usize,
    /// The most [`Depth::escapes`] before the scan stops (#1534).
    max_escapes: u64,
    /// The escape work of the text nodes and attribute values done with.
    escapes_done: u64,
    /// The text node html5ever is adding to where the scan is, as far as
    /// the scan can tell: it ends at a start tag that inserts an element
    /// or at a comment, and goes on past end tags and tags html5ever
    /// ignores, which errs high.
    run: Run,
    /// The text html5ever moves in front of each open table (foster
    /// parenting), innermost last. It joins the text that was in front of
    /// the table when it opened, and text fostered from anywhere in that
    /// table, so it ends only with its own table: a table nested in a cell
    /// leaves the outer one's alone.
    fostered: Vec<Run>,
    /// The [`Run::cost`]s of `fostered` but the innermost, summed.
    fostered_below: u64,
    open: Vec<Elem>,
    /// Where in `open` each name is, innermost last.
    at: HashMap<String, Vec<usize>>,
    /// Where in `open` each class is, innermost last.
    class: [Vec<usize>; CLASSES],
    segments: Vec<Segment>,
    /// The pending formatting elements of all segments.
    pending: usize,
    /// Tags seen inside CDATA sections, counted for good in case html5ever
    /// reads a section as markup (whether it's CDATA at all depends on the
    /// namespace the scan follows), and inside raw text read while an SVG or
    /// MathML element is open. Other raw text adds nothing (#1296):
    /// [`raw_text_end`] and [`script_end`] follow the tokenizer, and a
    /// property test checks them against html5ever.
    in_text: usize,
    /// Whether the model's stack may have left html5ever's at some point:
    /// an adoption made elements inert or removed a copy, an SVG or MathML
    /// end tag was kept open in case copies were above it, or a CDATA
    /// section the scan read as text had a `<` in it (html5ever reads it
    /// as a bogus comment when an HTML copy of a pending formatting element
    /// is on top, and the markup after it may open or hide anything).
    /// Sticky: once it may have, popping what showed it proves nothing
    /// (#1336 self-review).
    desync: bool,
    /// How many of `open` are SVG or MathML elements. While any is, the scan
    /// may read HTML rules where html5ever is still in foreign content (an
    /// inert top, an element the scan keeps open that html5ever closed),
    /// and there a `<style>` isn't
    /// raw text at all. The cheap test in front of
    /// [`Depth::raw_text_may_be_markup`], which clears the raw text under an
    /// integration point the model certainly shares with html5ever (#1336).
    foreign_open: usize,
    /// Ranges of `open`, sorted and disjoint, that html5ever may have
    /// removed while the model keeps them (the adoption agency). Still
    /// counted, and still scope boundaries, but no end tag closes them and
    /// they're never the current node: closing one would pop elements
    /// html5ever keeps open above wherever it really is.
    inert: Vec<(usize, usize)>,
    /// The insertion mode of each open template.
    template_modes: Vec<Mode>,
    /// html5ever's form element pointer: where the form is, and its `seq`.
    form: Option<(usize, u64)>,
    /// Where html5ever opened the current segment's pending formatting
    /// elements again, and the copies are still open: each `r` is just
    /// under `open[r]`, the element whose insertion reconstructed the list
    /// (or on top, for text or a void element, with `r` the length then).
    /// Increasing; a place goes when `open[r - 1]` is popped.
    reopened: Vec<usize>,
    /// Whether some pending elements haven't been opened again since they
    /// became pending: the next reconstruct point opens them on top.
    not_yet: bool,
    /// Just past a `<pre>` or `<listing>` start tag: html5ever drops a
    /// newline that starts the text there.
    lf_at: Option<usize>,
    /// Copies of pending elements html5ever took out of the middle of the
    /// stack (a misnested `<a>`, #1359): what they hold stays open, so each
    /// still counts while its place is in [`Depth::reopened`], the other
    /// copies opened there with it still open (#1754: closing a `<select>`
    /// at that place left them), whatever is above. Sorted, with how many
    /// sit at each place.
    removed_copies: Vec<(usize, usize)>,
    /// The sum of `removed_copies`' counts.
    removed: usize,
    /// Formatting elements the model made inert while they were still on
    /// the list, by name: (`seq`, place in `open`), latest on top. An
    /// adoption took what sat between its formatting element and its
    /// furthest block off html5ever's stack, but a formatting element there
    /// may live on as a clone, on the stack and the list (#1754). Filled
    /// as [`Depth::last_named`] passes over them, so each goes in once.
    inert_entries: HashMap<String, BinaryHeap<(u64, usize)>>,
    seq: u64,
    /// Text that follows the element just opened.
    text: Option<Text>,
    /// The table text html5ever holds back in `InTableText` so far, while
    /// only a stray `<` or a `</>` came between its runs (#2202 review).
    table_text: TableText,
}

/// The character tokens of the table text html5ever's `InTableText` holds
/// back: it puts whitespace straight into the table, but once any of the
/// text is non-whitespace it fosters all of it with the in-body rules,
/// which reconstruct at each token (#2202 review).
#[derive(Clone, Copy, Default)]
struct TableText {
    /// Whitespace tokens not charged yet.
    whitespace: usize,
    /// Whether the text holds non-whitespace: then all of it is fostered.
    nonspace: bool,
}

impl Depth {
    fn new(max: usize) -> Self {
        Self {
            max,
            peak: 0,
            max_work: Work::UNLIMITED,
            work: Work::default(),
            max_attrs: usize::MAX,
            most_attrs: 0,
            max_escapes: u64::MAX,
            escapes_done: 0,
            run: Run::default(),
            fostered: Vec::new(),
            fostered_below: 0,
            in_text: 0,
            desync: false,
            foreign_open: 0,
            inert: Vec::new(),
            open: Vec::new(),
            at: HashMap::new(),
            class: Default::default(),
            segments: vec![Segment::new(u64::MAX, 0)],
            pending: 0,
            template_modes: Vec::new(),
            form: None,
            reopened: Vec::new(),
            not_yet: false,
            lf_at: None,
            removed_copies: Vec::new(),
            removed: 0,
            inert_entries: HashMap::new(),
            seq: 0,
            text: None,
            table_text: TableText::default(),
        }
    }

    fn scan(&mut self, html: &str) -> Flow {
        let bytes = html.as_bytes();
        let lower = html.to_ascii_lowercase();
        let mut i = 0;
        while let Some(rel) = lower.get(i..).and_then(|rest| rest.find('<')) {
            let lt = i.saturating_add(rel);
            let after = lt.saturating_add(1);
            if rel > 0 {
                self.text_between(&lower, i, lt);
            }
            self.lf_at = None;
            let rest = lower.get(lt..).unwrap_or_default();
            if rest.starts_with("<!--") {
                // A comment node ends the text node before it. ammonia
                // drops it, but the text on either side stays two nodes.
                self.end_run();
                self.table_text = TableText::default();
                // `<!-->` and `<!--->` end at once.
                let body = lt.saturating_add(4);
                let tail = lower.get(body..).unwrap_or_default();
                i = if tail.starts_with('>') {
                    body.saturating_add(1)
                } else if tail.starts_with("->") {
                    body.saturating_add(2)
                } else {
                    let Some(end) = comment_end(tail) else {
                        return ControlFlow::Continue(());
                    };
                    body.saturating_add(end)
                };
                continue;
            }
            let opening = bytes.get(after).is_some_and(u8::is_ascii_alphabetic);
            let closing = bytes.get(after) == Some(&b'/')
                && bytes
                    .get(after.saturating_add(1))
                    .is_some_and(u8::is_ascii_alphabetic);
            if !opening && !closing {
                if rest.starts_with("</>") {
                    i = lt.saturating_add(3);
                } else if html.get(lt..).is_some_and(|r| r.starts_with("<![CDATA["))
                    && self.foreign()
                {
                    // A CDATA section, in SVG and MathML only: text.
                    self.table_text = TableText::default();
                    let section = html.get(lt..).unwrap_or_default();
                    let end = section.find("]]>");
                    // Count its tags for good, in case html5ever reads it
                    // as markup: whether it's CDATA at all depends on the
                    // namespace the scan follows.
                    let text = section
                        .get(..end.unwrap_or(section.len()))
                        .unwrap_or_default();
                    self.desync |= text.contains('<');
                    // Its characters are text: in an integration point,
                    // html5ever opens the pending formatting elements again
                    // for them, as for any text.
                    // At an integration point each character token of it
                    // reconstructs too (#2202 review): see `cdata_tokens`.
                    if !text.is_empty() {
                        self.charge_walks(cdata_tokens(text));
                    }
                    if !text.is_empty() && self.not_yet {
                        self.maybe_reopen_at_top();
                    }
                    self.in_text = self.in_text.saturating_add(tags_in(text));
                    self.check(0)?;
                    self.count_text_work(text)?;
                    self.hedge_markup(text)?;
                    self.run.add(text.as_bytes());
                    let Some(end) = end else {
                        return ControlFlow::Continue(());
                    };
                    i = lt.saturating_add(end).saturating_add(3);
                } else if matches!(bytes.get(after), Some(b'!' | b'?' | b'/')) {
                    // A bogus comment or a doctype, to the next `>`.
                    self.table_text = TableText::default();
                    let Some(gt) = lower.get(after..).and_then(|r| r.find('>')) else {
                        return ControlFlow::Continue(());
                    };
                    i = after.saturating_add(gt).saturating_add(1);
                } else {
                    // A `<` that starts no tag is text.
                    self.text_gap("<");
                    i = after;
                }
                continue;
            }
            let name_start = if closing {
                after.saturating_add(1)
            } else {
                after
            };
            let mut name_end = name_start;
            while bytes
                .get(name_end)
                .is_some_and(|b| !b.is_ascii_whitespace() && !matches!(b, b'/' | b'>'))
            {
                name_end = name_end.saturating_add(1);
            }
            let name = lower.get(name_start..name_end).unwrap_or_default();
            // A tag cut off by the end of the input is dropped.
            let Some(tag) = tag_end(bytes, name_end) else {
                return ControlFlow::Continue(());
            };
            i = tag.end;
            // A tag ends the table text html5ever holds back.
            self.table_text = TableText::default();
            self.read_attrs(&tag, !closing)?;
            self.count_work(name, closing)?;
            if closing {
                // html5ever reads `</br>` as `<br>`.
                if name == "br" {
                    self.end_run();
                }
                self.end(name);
                continue;
            }
            let seq = self.seq;
            self.start(name, &tag)?;
            // A void element html5ever inserted without the model pushing
            // anything still ends the text node. In a table it may go in
            // front of the table instead, which ends nothing the scan
            // follows: the fostered text there never ends.
            if self.seq == seq && void(name) {
                self.end_run();
            }
            let Some(text) = self.text.take() else {
                continue;
            };
            let content = lower.get(tag.end..).unwrap_or_default();
            let close = match text {
                Text::Plain => None,
                Text::Raw => raw_text_end(content, name),
                Text::Script => script_end(content),
            };
            // Markup in the text doesn't nest, so a minified script full of
            // `i<n` in a shallow newsletter adds nothing (#1296): the scan ends
            // the text where html5ever does, or at the end of the input with
            // it. With an SVG or MathML element open, html5ever may not read
            // it as text at all, so its tags count for good, unless it
            // certainly does (#1336).
            if self.foreign_open > 0 && self.raw_text_may_be_markup() {
                let text = content
                    .get(..close.unwrap_or(content.len()))
                    .unwrap_or_default();
                self.in_text = self.in_text.saturating_add(tags_in(text));
                self.check(0)?;
                self.count_text_work(text)?;
                self.hedge_markup(text)?;
            }
            // `<plaintext>` leaves the tree builder in its mode: each
            // character token of the rest reconstructs, as text between
            // tags does (#2170 self-review).
            if matches!(text, Text::Plain) {
                self.charge_tokens(content, false);
            }
            // The text stays in the tree unless ammonia drops the element
            // with its content, and its references are decoded there.
            if !super::policy::CLEAN_CONTENT_TAGS.contains(&name) {
                let text = content
                    .get(..close.unwrap_or(content.len()))
                    .unwrap_or_default();
                self.run.add(text.as_bytes());
            }
            let Some(close) = close else {
                return ControlFlow::Continue(());
            };
            // Text mode: any closing tag closes the element.
            self.pop();
            let closer_name_end = tag
                .end
                .saturating_add(close)
                .saturating_add(2)
                .saturating_add(name.len());
            let Some(closer) = tag_end(bytes, closer_name_end) else {
                return ControlFlow::Continue(());
            };
            // html5ever pops the element, from the top; ammonia sees no tag,
            // but the tokenizer and tree builder do, so it counts (#2162
            // self-review).
            self.work.tags = self.work.tags.saturating_add(1);
            self.stop_if_over()?;
            self.read_attrs(&closer, false)?;
            i = closer.end;
        }
        // Text after the last tag reconstructs too (#1531), and goes on the
        // last text node (#1534).
        if i < lower.len() {
            self.text_between(&lower, i, lower.len());
        }
        ControlFlow::Continue(())
    }

    /// The text of `lower[from..to]`, between two tags or after the last.
    fn text_between(&mut self, lower: &str, from: usize, to: usize) {
        let mut text = lower.get(from..to).unwrap_or_default();
        if self.lf_at.take() == Some(from) {
            text = text
                .strip_prefix("\r\n")
                .or_else(|| text.strip_prefix(['\r', '\n']))
                .unwrap_or(text);
        }
        if !text.is_empty() {
            self.text_gap(text);
        }
    }

    /// The estimated depth now.
    fn depth(&self) -> usize {
        self.open
            .len()
            .saturating_add(self.pending)
            .saturating_add(self.removed)
            .saturating_add(self.in_text)
    }

    /// Records the depth with `extra` more levels in the peak, and returns it.
    fn note(&mut self, extra: usize) -> usize {
        let depth = self.depth().saturating_add(extra);
        self.peak = self.peak.max(depth);
        depth
    }

    /// Charges a tag, before it's handled: one to [`Work::tags`], and the
    /// depth to [`Work::walk`] where html5ever may walk the stack (#1530,
    /// #2162). Stops the scan once any class is over its cap, or the escape
    /// work is (#1534): what text added since the last tag cost.
    fn count_work(&mut self, name: &str, closing: bool) -> Flow {
        // A `<table>` start tag costs twice a `<br>` (610 ms for 400,000
        // against 325), and so does any tag while a link is open (the link
        // pass walks its frames), so each adds one unit; they add up for a
        // table in a link. An `<a>` start tag opens its link, and its end tag
        // closes it, so they are counted that way, and a link html5ever
        // opens again is one (#2166).
        let table = !closing && name == "table";
        let in_link = if name == "a" {
            !closing
        } else {
            self.in_open_link() || self.link_pending()
        };
        let units = 1 + usize::from(table) + usize::from(in_link);
        self.work.tags = self.work.tags.saturating_add(units);
        if self.walks(name, closing) {
            self.work.walk = self.work.walk.saturating_add(self.depth());
        }
        self.stop_if_over()
    }

    /// Whether a link is open in the model.
    fn in_open_link(&self) -> bool {
        self.at.get("a").is_some_and(|at| !at.is_empty())
    }

    /// Whether a link is pending in the current segment: popped while still
    /// on the list, so html5ever opens it again at the next reconstruct
    /// point (`<p><a href></p>`, `<b><a href></b>`), where the tags that
    /// follow are in a link the model's `at` no longer has (#2166 review).
    fn link_pending(&self) -> bool {
        self.segments
            .last()
            .and_then(|s| s.pending.get("a"))
            .is_some_and(|p| !p.is_empty())
    }

    /// Whether any class of the work, or the escape work, is over its cap.
    fn over(&self) -> bool {
        self.work.over(&self.max_work) || self.escapes() > self.max_escapes
    }

    fn stop_if_over(&self) -> Flow {
        if self.over() {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    }

    /// Whether html5ever may walk the stack of open elements at the tag
    /// `name` (#2162). It doesn't only for a few tags, and only while the
    /// model is plainly html5ever's in-body state (or in a cell or a
    /// caption, which hand them to it): no formatting element
    /// open (its reconstruct points walk down to the innermost one on the
    /// list), none pending or removed, nothing inert or foreign, no tags
    /// counted from text. Then a `<br>`, a `<span>` or an `<img>` adds an
    /// element where the list of active formatting elements has nothing to
    /// open again (`reconstruct_active_formatting_elements` stops at an
    /// empty list or a marker), and a `</b>` or `</span>` with nothing of
    /// that name open stops at the current node when that's the element
    /// itself or a special one ("any other end tag"). Everything else, and
    /// every tag the scan doesn't know, is charged as a walker: the
    /// `in_scope` checks of `</p>`, `<hr>`, `<li>`, `<table>` and the block
    /// tags, and the adoption agency, walk down from the top; so do an
    /// `<input>`, and an `<img>` once a `<form>` has set html5ever's form
    /// pointer.
    fn walks(&mut self, name: &str, closing: bool) -> bool {
        let plain = !self.desync
            && self.inert.is_empty()
            && self.foreign_open == 0
            && self.pending == 0
            && self.removed == 0
            && self.in_text == 0
            && !self.not_yet
            && self.class.get(FORMATTING).is_none_or(Vec::is_empty)
            // In a cell or a caption html5ever hands these tags to the
            // in-body rules after matching their names (#2162 self-review).
            && matches!(self.mode(), Mode::Body | Mode::Cell | Mode::Caption);
        if !plain {
            return true;
        }
        if closing && name != "br" {
            let stops = self
                .open
                .last()
                .is_none_or(|e| e.ns == Ns::Html && (e.key == name || special(&e.key)));
            return !(stops && (formatting(name) || inline(name)));
        }
        // html5ever 0.40.1 walks the stack for these void tags too (#2162
        // review): `<input>` looks for a `select` in scope (`rules.rs`, the
        // `<input>` arm), and with its form pointer set, `insert_element`
        // looks for a `template` on the whole stack for each
        // form-associatable element (`mod.rs`, step 12), of which `img`
        // and `input` are the void ones (`<image>` is read as `<img>`).
        // A `<form` in text the scan skips (CDATA) needs nothing here: the
        // tags there count in `in_text` for good, so every tag after walks.
        let form = self.form.is_some();
        if name == "input" || form && matches!(name, "img" | "image") {
            return true;
        }
        !(inline(name)
            || void(name) && name != "hr"
            || formatting(name) && !matches!(name, "a" | "nobr"))
    }

    /// Adds the work of text the scan skips but html5ever may read as
    /// markup (a CDATA section, raw text with an SVG or MathML element open):
    /// each start or end tag in it at the depth now, which already counts
    /// its start tags. Otherwise a run of `</p>` there would walk the whole
    /// stack in html5ever each and cost nothing here (#1530 self-review).
    /// Charged as walkers, as the scan can't tell what they are (#2162).
    fn count_text_work(&mut self, text: &str) -> Flow {
        let tags = markup_in(text);
        self.work.tags = self.work.tags.saturating_add(tags);
        self.work.walk = self
            .work
            .walk
            .saturating_add(tags.saturating_mul(self.depth()));
        self.stop_if_over()
    }

    /// Charges the attributes of the tags in text the scan skips but
    /// html5ever may read as markup, as [`Depth::read_attrs`] does for the
    /// tags it reads, and all of the text as one text node for the escape
    /// work: html5ever may leave SVG or MathML there and keep it, even in
    /// an element ammonia otherwise drops with its content (#1533, #1534
    /// self-review). Each tag is read once, so this stays linear.
    fn hedge_markup(&mut self, text: &str) -> Flow {
        self.escapes_done = self
            .escapes_done
            .saturating_add(Run::of(text.as_bytes()).cost());
        let bytes = text.as_bytes();
        let mut i = 0;
        while let Some(rel) = bytes
            .get(i..)
            .and_then(|r| r.iter().position(|&b| b == b'<'))
        {
            let mut name_start = i.saturating_add(rel).saturating_add(1);
            if bytes.get(name_start) == Some(&b'/') {
                name_start = name_start.saturating_add(1);
            }
            if !bytes.get(name_start).is_some_and(u8::is_ascii_alphabetic) {
                i = name_start;
                continue;
            }
            let mut name_end = name_start;
            while bytes
                .get(name_end)
                .is_some_and(|b| !b.is_ascii_whitespace() && !matches!(b, b'/' | b'>'))
            {
                name_end = name_end.saturating_add(1);
            }
            let Some(tag) = tag_end(bytes, name_end) else {
                break;
            };
            self.read_attrs(&tag, true)?;
            i = tag.end;
        }
        self.stop_if_over()
    }

    fn check(&mut self, extra: usize) -> Flow {
        if self.note(extra) > self.max {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    }

    fn foreign(&self) -> bool {
        self.open.last().is_some_and(|e| e.ns != Ns::Html) && !self.top_inert()
    }

    fn top_is(&self, name: &str) -> bool {
        self.open.last().is_some_and(|e| e.is_html(name)) && !self.top_inert()
    }

    /// Whether html5ever's current node may be a formatting element it
    /// opened again rather than the top of `open`. Text and void elements
    /// such as `<input>` reconstruct the list of active formatting elements
    /// without pushing anything the model keeps. So while the current
    /// segment has pending elements opened again on top, a body-mode check
    /// of the current node leaves it open. They're under the current node
    /// once anything is pushed, until it's popped.
    fn may_have_reopened(&self) -> bool {
        let len = self.open.len();
        self.segments.last().is_some_and(|s| s.count > 0)
            && self.reopened.last().is_some_and(|&r| len <= r)
    }

    /// Pushes an element whose insertion first opens the pending formatting
    /// elements again, under it.
    fn push_reopening(&mut self, name: &str, ns: Ns, tag: &Tag) -> Flow {
        self.reopen_at_top();
        self.push(name, ns, tag)
    }

    /// A reconstruct point: html5ever opens the pending formatting elements
    /// that aren't open again, on top of `open`. Those already opened again
    /// are the list's entries now, so they aren't opened twice.
    fn reopen_at_top(&mut self) {
        if self.not_yet && self.segments.last().is_some_and(|s| s.count > 0) {
            self.maybe_reopen_at_top();
            self.not_yet = false;
        }
    }

    /// A point that may reconstruct (text where the model doesn't follow
    /// html5ever's mode): the copies may be on top, and may still wait to
    /// be opened again, which errs high both ways.
    ///
    /// Each time it opens them, html5ever makes a new copy of each with its
    /// attributes, however many times the same element was opened before:
    /// that's charged to the work (#1531). The copies end the text node
    /// html5ever was adding to.
    fn maybe_reopen_at_top(&mut self) {
        if self.not_yet && self.segments.last().is_some_and(|s| s.count > 0) {
            let len = self.open.len();
            if self.reopened.last().is_none_or(|&r| r < len) {
                self.reopened.push(len);
                let (weight, escapes) = self
                    .segments
                    .last()
                    .map_or((0, 0), |s| (s.weight, s.escapes));
                self.work.copies = self
                    .work
                    .copies
                    .saturating_add(weight.saturating_mul(STEPS_PER_COPY));
                self.end_run();
                self.escapes_done = self.escapes_done.saturating_add(escapes);
            }
        }
    }

    /// The levels html5ever's `reconstruct_active_formatting_elements` may
    /// walk at one character token of text (#2170). Its first check,
    /// `is_marker_or_open`, looks down the stack of open elements from the
    /// top for the last entry on the list of active formatting elements,
    /// and stops at once when that's a marker. So with nothing pending or
    /// opened again in the current segment, the walk ends at the formatting
    /// elements opened above the last marker (a cell, a caption, a
    /// template, an object): the lowest of them bounds it, and with none it
    /// costs nothing. With elements pending or copies opened again, or
    /// where the model may not follow html5ever, the whole depth, to err
    /// high.
    fn reconstruct_walk(&self) -> usize {
        let segment = self.segments.last();
        if segment.is_some_and(|s| s.count > 0)
            || self.removed > 0
            || self.desync
            || self.in_text > 0
            || !self.inert.is_empty()
        {
            return self.depth();
        }
        let Some(formatting) = self.class.get(FORMATTING) else {
            return 0;
        };
        let marker = segment.map_or(0, |s| s.start);
        let from = formatting.partition_point(|&at| at < marker);
        formatting
            .get(from)
            .map_or(0, |&lowest| self.open.len().saturating_sub(lowest))
    }

    /// Charges the walk for the character tokens html5ever makes of `text`
    /// at a point where it reconstructs for each (#2170). `first_charged`:
    /// [`Depth::text_gap`] charged the first token's walk already, with
    /// elements pending (#2162).
    fn charge_tokens(&mut self, text: &str, first_charged: bool) {
        let mut tokens = text_tokens(text);
        if first_charged {
            tokens = tokens.saturating_sub(1);
        }
        self.charge_walks(tokens);
    }

    /// Charges `tokens` character tokens what html5ever's reconstruct may
    /// walk at each.
    fn charge_walks(&mut self, tokens: usize) {
        let walk = self.reconstruct_walk();
        if walk > 0 {
            self.work.walk = self.work.walk.saturating_add(walk.saturating_mul(tokens));
        }
    }

    /// Text between tags: html5ever's in-body rules reconstruct for any
    /// character, whitespace too, and so do cells, captions and templates,
    /// and the table modes for text they foster parent. Whitespace in a
    /// table, and text in SVG or MathML, may not.
    ///
    /// The text then goes on the text node html5ever is adding to, or on
    /// the text it fosters in front of the table, for the escape work
    /// (#1534).
    ///
    /// Inside an open `<a>` the link pass looks over its whole frame stack
    /// for each text (`Visibility::look`), and with pending formatting
    /// elements html5ever may walk the stack to open them again, so then
    /// the text is charged the depth as a walker (#2162). Each character
    /// token of the text is charged what html5ever's reconstruct may walk
    /// there: see [`Depth::reconstruct_walk`] and [`text_tokens`] (#2170).
    fn text_gap(&mut self, text: &str) {
        let first_charged = self.pending > 0;
        if first_charged || self.at.get("a").is_some_and(|at| !at.is_empty()) {
            self.work.walk = self.work.walk.saturating_add(self.depth());
        }
        let nonspace = text.bytes().any(|b| !b.is_ascii_whitespace());
        // In a `<colgroup>`, html5ever pops it at the first non-whitespace
        // character and reads the text again in the table, which fosters
        // it (`InColumnGroup`, #2202 review).
        if nonspace
            && !self.foreign()
            && matches!(self.mode(), Mode::ColumnGroup)
            && self.top_is("colgroup")
        {
            self.pop();
        }
        let body = matches!(
            self.mode(),
            Mode::Body | Mode::Cell | Mode::Caption | Mode::Template
        );
        let table =
            matches!(self.mode(), Mode::Table | Mode::TableBody | Mode::Row) && !self.foreign();
        let fostered = table && nonspace;
        // Each character token html5ever makes of the text reconstructs
        // (#2170). Text in SVG or MathML is charged too: at an integration
        // point html5ever reads it with the in-body rules.
        if body || fostered || self.foreign() {
            self.charge_tokens(text, first_charged);
        }
        if table {
            self.table_whitespace(text, nonspace, first_charged);
        }
        if self.not_yet {
            if !self.foreign() && (body || fostered) {
                self.reopen_at_top();
            } else {
                self.maybe_reopen_at_top();
            }
        }
        match self.fostered.last_mut() {
            Some(run) if fostered => run.add(text.as_bytes()),
            _ => self.run.add(text.as_bytes()),
        }
    }

    /// Whitespace in a table that html5ever fosters with the in-body rules,
    /// which reconstruct at each token (#2202 review): all of it where its
    /// current node is an element fostered out of the table
    /// (`process_chars_in_table`), and the table text it holds back once
    /// any of it is non-whitespace, across a stray `<` or a `</>`
    /// ([`TableText`]). The rest goes straight into the table, and costs
    /// no walk.
    fn table_whitespace(&mut self, text: &str, nonspace: bool, first_charged: bool) {
        let in_table = ["table", "tbody", "thead", "tfoot", "tr"]
            .iter()
            .any(|name| self.top_is(name));
        if !in_table {
            if !nonspace {
                self.charge_tokens(text, first_charged);
            }
            return;
        }
        if nonspace {
            let held = std::mem::take(&mut self.table_text.whitespace);
            self.charge_walks(held);
            self.table_text.nonspace = true;
        } else if self.table_text.nonspace {
            self.charge_tokens(text, first_charged);
        } else {
            let mut tokens = text_tokens(text);
            if first_charged {
                tokens = tokens.saturating_sub(1);
            }
            self.table_text.whitespace = self.table_text.whitespace.saturating_add(tokens);
        }
    }

    /// Ends the text node html5ever is adding to where the scan is: an
    /// element went in, or the current node changed.
    fn end_run(&mut self) {
        self.escapes_done = self.escapes_done.saturating_add(self.run.cost());
        self.run = Run::default();
    }

    /// The escape work so far: for each text node and attribute value, the
    /// bytes that make html5ever's serialiser stop, times its length
    /// (#1534). At each stop, `write_escaped` (html5ever 0.40's
    /// `serialize/mod.rs`) looks for the next `<`, `>` or quote over all
    /// the rest of the text before it looks for the next `&` or `0xC2`, so
    /// a long text full of them costs their number times its length.
    fn escapes(&self) -> u64 {
        self.escapes_done
            .saturating_add(self.run.cost())
            .saturating_add(self.fostered_below)
            .saturating_add(self.fostered.last().map_or(0, |r| r.cost()))
    }

    /// The attributes of a tag the scan reads as markup: stops the scan past
    /// [`Depth::max_attrs`], and charges what html5ever's tokenizer spends
    /// comparing their names (#1533). A start tag's attribute values go to
    /// the escape work (#1534); an end tag's are dropped.
    fn read_attrs(&mut self, tag: &Tag, start: bool) -> Flow {
        self.most_attrs = self.most_attrs.max(tag.attrs);
        if tag.attrs > self.max_attrs {
            return ControlFlow::Break(());
        }
        let pairs = tag.attrs.saturating_mul(tag.attrs.saturating_sub(1)) / 2;
        self.work.attr_pairs = self
            .work
            .attr_pairs
            .saturating_add(pairs / ATTR_PAIRS_PER_STEP);
        if start {
            self.escapes_done = self.escapes_done.saturating_add(tag.value_cost);
        }
        ControlFlow::Continue(())
    }

    /// Whether html5ever may read the text after the raw-text element just
    /// opened as markup, with an SVG or MathML element open (#1336). It
    /// certainly reads it as raw text when the element is HTML and the
    /// nearest SVG or MathML element under it is an HTML or MathML text
    /// integration point: a start tag there, or above it under HTML
    /// elements, goes by the HTML rules (the adjusted current node check),
    /// and those open the element in a raw-text state. That holds only if
    /// the model's stack has been html5ever's all along (see
    /// [`Depth::desync`]): the adoption agency may have closed the
    /// integration point or moved what's above it, even from a formatting
    /// element far below it (a misnested `<a>` whose furthest block is the
    /// `annotation-xml` takes the `<math>` under it off the stack).
    fn raw_text_may_be_markup(&self) -> bool {
        if self.desync {
            return true;
        }
        let Some((top, below)) = self.open.split_last() else {
            return true;
        };
        if top.ns != Ns::Html {
            return true;
        }
        let Some(k) = below.iter().rposition(|e| e.ns != Ns::Html) else {
            return true;
        };
        !below
            .get(k)
            .is_some_and(|e| matches!(e.ip, Ip::Html | Ip::AnnotationHtml | Ip::Text))
    }

    fn top_inert(&self) -> bool {
        self.open
            .len()
            .checked_sub(1)
            .is_some_and(|j| self.is_inert(j))
    }

    fn is_inert(&self, j: usize) -> bool {
        is_inert(&self.inert, j)
    }

    /// Makes `open[from..to]` inert, merging it with the ranges it touches.
    /// Each range is merged away at most once, so this is amortised
    /// logarithmic.
    fn make_inert(&mut self, from: usize, to: usize) {
        let to = to.min(self.open.len());
        if from >= to {
            return;
        }
        self.desync = true;
        let lo = self.inert.partition_point(|&(_, end)| end < from);
        let hi = self.inert.partition_point(|&(start, _)| start <= to);
        let (mut a, mut b) = (from, to);
        if let Some(range) = self.inert.get(lo..hi) {
            for &(start, end) in range {
                a = a.min(start);
                b = b.max(end);
            }
        }
        self.inert.splice(lo..hi.max(lo), [(a, b)]);
    }

    /// What an adoption's rounds took off html5ever's stack between a
    /// formatting element and the last special element above it: what
    /// isn't special in `open[from..to]` stays counted but inert. The
    /// special elements stay live: each round only moves the clone above
    /// the next one, and html5ever keeps them (#1754 self-review: making
    /// the furthest block inert let a later `</div>` close the outer one).
    /// Past [`SPECIALS_LOOKED_AT`] of them, the whole range is inert,
    /// specials too, as before #1754, so a long run costs no more than that:
    /// leaving the first ones live let a `</div>` skip the later ones and
    /// close the last live one, popping them all (#1806 self-review).
    fn inert_but_specials(&mut self, from: usize, to: usize) {
        let (first, past) = self.class.get(SPECIAL).map_or((0, 0), |stack| {
            (
                stack.partition_point(|&j| j < from),
                stack.partition_point(|&j| j < to),
            )
        });
        if past.saturating_sub(first) > SPECIALS_LOOKED_AT {
            self.make_inert(from, to);
            return;
        }
        let mut lo = from;
        for k in 0..SPECIALS_LOOKED_AT {
            let Some(j) = self
                .class
                .get(SPECIAL)
                .and_then(|stack| stack.get(first.saturating_add(k)))
                .copied()
                .filter(|&j| j < to)
            else {
                break;
            };
            self.make_inert(lo, j);
            lo = j.saturating_add(1);
        }
        self.make_inert(lo, to);
    }

    fn push(&mut self, name: &str, ns: Ns, tag: &Tag) -> Flow {
        if ns == Ns::Html && name == "table" {
            // The text in front of the table is the node its fostered text
            // joins.
            let before = std::mem::take(&mut self.run);
            if let Some(outer) = self.fostered.last() {
                self.fostered_below = self.fostered_below.saturating_add(outer.cost());
            }
            self.fostered.push(before);
        }
        self.end_run();
        let index = self.open.len();
        let (key, classes, ip) = match ns {
            Ns::Html => (name.to_owned(), html_classes(name), Ip::None),
            Ns::Svg | Ns::Math => {
                let ip = match (ns, name) {
                    (Ns::Math, "mi" | "mo" | "mn" | "ms" | "mtext") => Ip::Text,
                    (Ns::Math, "annotation-xml") if tag.html_encoding => Ip::AnnotationHtml,
                    (Ns::Svg, "foreignobject" | "desc" | "title") => Ip::Html,
                    _ => Ip::None,
                };
                // In html5ever's default scope, but not special: its
                // `special_tag` names HTML elements only, so a `<li>` in a
                // `<desc>` still closes the `<li>` outside the `<svg>`.
                // Treating them as special would leave the scan in foreign
                // content, where it reads `<![CDATA[` differently. Not an
                // `annotation-xml`, with or without an HTML encoding: unlike
                // the spec's, html5ever's default scope leaves it out, so a
                // `</dd>` over one closes the `<math>` and the `<dd>`
                // (#1336, found at 50,000 cases).
                let scoped = matches!(ip, Ip::Text | Ip::Html);
                let classes = if scoped {
                    1 << SCOPE | 1 << BUTTON_SCOPE | 1 << LIST_SCOPE
                } else {
                    0
                };
                (format!("^{name}"), classes, ip)
            }
        };
        for (c, stack) in self.class.iter_mut().enumerate() {
            if classes & (1 << c) != 0 {
                stack.push(index);
            }
        }
        self.at.entry(key.clone()).or_default().push(index);
        let html = ns == Ns::Html;
        let is_marker = html && marker(name);
        if is_marker {
            self.segments
                .push(Segment::new(self.seq, index.saturating_add(1)));
        }
        if html && name == "template" {
            self.template_modes.push(Mode::Template);
        }
        let entry = (html && formatting(name))
            .then(|| self.segments.len().checked_sub(1))
            .flatten()
            .and_then(|at| Some((at, self.segments.get(at)?.id)));
        if ns != Ns::Html {
            self.foreign_open = self.foreign_open.saturating_add(1);
        }
        self.open.push(Elem {
            key,
            ns,
            ip,
            seq: self.seq,
            entry,
            dead: false,
            attrs: tag.attrs,
            bytes: tag.bytes,
            value_cost: tag.value_cost,
            sig: tag.sig,
        });
        self.seq = self.seq.saturating_add(1);
        self.check(0)
    }

    fn push_html(&mut self, name: &str) -> Flow {
        self.push(name, Ns::Html, &Tag::default())
    }

    /// Pops the current node, and any removed form under it.
    fn pop(&mut self) {
        self.pop_one();
        while self.open.last().is_some_and(|e| e.dead) {
            self.pop_one();
        }
    }

    fn pop_one(&mut self) {
        let Some(elem) = self.open.pop() else {
            return;
        };
        self.end_run();
        // Text fostered in front of a table joins only the text in front of
        // that table.
        if elem.is_html("table") {
            if let Some(run) = self.fostered.pop() {
                self.escapes_done = self.escapes_done.saturating_add(run.cost());
            }
            if let Some(outer) = self.fostered.last() {
                self.fostered_below = self.fostered_below.saturating_sub(outer.cost());
            }
        }
        if elem.ns != Ns::Html {
            self.foreign_open = self.foreign_open.saturating_sub(1);
        }
        let index = self.open.len();
        // Popped below where they were opened again, html5ever's copies
        // went too: pending again, for text to open on top.
        while self.reopened.last().is_some_and(|&r| index < r) {
            self.reopened.pop();
            self.not_yet = true;
        }
        while let Some(&(_, n)) = self.removed_copies.last().filter(|&&(at, _)| at > index) {
            self.removed_copies.pop();
            self.removed = self.removed.saturating_sub(n);
        }
        while self.inert.last().is_some_and(|&(from, _)| from >= index) {
            self.inert.pop();
        }
        if let Some(range) = self.inert.last_mut() {
            range.1 = range.1.min(index);
        }
        for stack in &mut self.class {
            while stack.last().is_some_and(|&j| j >= index) {
                stack.pop();
            }
        }
        if let Some(at) = self.at.get_mut(&elem.key) {
            while at.last().is_some_and(|&j| j >= index) {
                at.pop();
            }
        }
        // Popping a marker element leaves the list alone: html5ever clears
        // it only at the closers that call `clear_active_formatting_to_marker`
        // ([`Depth::clear_to_marker`]). A formatting element still on the
        // list may be opened again.
        if let Some((at, id)) = elem.entry {
            if let Some(segment) = self.segments.get_mut(at).filter(|s| s.id == id) {
                segment.add_pending(&elem, self.seq);
                self.pending = self.pending.saturating_add(1);
                self.not_yet = true;
            }
        }
    }

    /// Pops everything from `index` up.
    fn pop_to(&mut self, index: usize) {
        while self.open.len() > index {
            self.pop_one();
        }
        while self.open.last().is_some_and(|e| e.dead) {
            self.pop_one();
        }
    }

    /// The innermost live element of a class.
    fn last(&mut self, class: usize) -> Option<usize> {
        let stack = self.class.get_mut(class)?;
        while let Some(&j) = stack.last() {
            if self
                .open
                .get(j)
                .is_some_and(|e| !e.dead && e.key != UNNAMED)
            {
                return Some(j);
            }
            stack.pop();
        }
        None
    }

    /// The innermost live element named `key`.
    fn last_named(&mut self, key: &str) -> Option<usize> {
        let at = self.at.get_mut(key)?;
        while let Some(&j) = at.last() {
            let live = self.open.get(j).filter(|e| !e.dead && e.key == key);
            // Inert until popped, and popping it drops it from `at` too.
            if live.is_some() && !is_inert(&self.inert, j) {
                return Some(j);
            }
            if let Some(e) = live.filter(|e| e.entry.is_some()) {
                if let Some(heap) = self.inert_entries.get_mut(key) {
                    heap.push((e.seq, j));
                } else {
                    self.inert_entries
                        .entry(key.to_owned())
                        .or_default()
                        .push((e.seq, j));
                }
            }
            at.pop();
        }
        None
    }

    /// The latest inert element named `name` still on the list after the
    /// last marker, if it's later than the live one (see
    /// [`Depth::inert_entries`]): html5ever may hold a clone of it, and an
    /// end tag, `<a>` or `<nobr>` would adopt that clone (#1754).
    ///
    /// Not under a live `<select>`: html5ever's rounds there may stop at the
    /// `<select>` or pass it, and the model can't tell which. Taking what's
    /// above it as popped would end an `<svg>` or `<math>` the scan keeps
    /// current, and the HTML read in its place (an `<input>` closing the
    /// `<select>`) counted too low (#1754 self-review). Leaving the entry
    /// inert, as before #1754, errs high there.
    ///
    /// html5ever looks only at the list, so a live element hides the inert
    /// entry only while it is on the list itself (#1806 review). The model
    /// clears a live element's entry only where it makes it inert or pops
    /// it, so the innermost live one is on the list; the filter keeps that
    /// from mattering if a later change breaks it.
    fn inert_entry(&mut self, name: &str) -> Option<usize> {
        let live = self.last_named(name);
        let start = self.segments.last()?.start;
        let live_seq = live
            .and_then(|i| self.open.get(i))
            .filter(|e| e.entry.is_some())
            .map(|e| e.seq);
        let heap = self.inert_entries.get_mut(name)?;
        let mut found = None;
        while let Some(&(seq, j)) = heap.peek() {
            let on_list = self
                .open
                .get(j)
                .is_some_and(|e| e.seq == seq && !e.dead && e.entry.is_some());
            if on_list && is_inert(&self.inert, j) {
                found = (j >= start && live_seq.is_none_or(|s| s < seq)).then_some(j);
                break;
            }
            heap.pop();
        }
        let j = found?;
        let select = self.last_named("select");
        select.is_none_or(|s| s < j).then_some(j)
    }

    /// Whether the element at `index` is in the scope `class`.
    fn in_scope(&mut self, index: usize, class: usize) -> bool {
        self.last(class).is_none_or(|s| s <= index)
    }

    fn named_in_scope(&mut self, name: &str, class: usize) -> Option<usize> {
        let index = self.last_named(name)?;
        self.in_scope(index, class).then_some(index)
    }

    fn generate_implied_end(&mut self, except: Option<&str>) {
        while let Some(top) = self.open.last() {
            if top.ns != Ns::Html
                || !implied_end(&top.key)
                || Some(top.key.as_str()) == except
                || self.top_inert()
                || self.may_have_reopened()
            {
                break;
            }
            self.pop();
        }
    }

    fn close_p(&mut self) {
        if let Some(p) = self.named_in_scope("p", BUTTON_SCOPE) {
            self.pop_to(p);
        }
    }

    fn close_in_scope(&mut self, name: &str, class: usize) {
        if let Some(index) = self.named_in_scope(name, class) {
            self.pop_to(index);
        }
    }

    /// Pops until the current node is one of `names`, or nothing is left.
    fn clear_to(&mut self, names: &[&str]) {
        while let Some(top) = self.open.last() {
            if top.ns == Ns::Html && names.contains(&top.key.as_str()) || self.top_inert() {
                break;
            }
            self.pop();
        }
    }

    fn mode(&mut self) -> Mode {
        let Some(c) = self.last(CONTEXT) else {
            return Mode::Body;
        };
        match self.open.get(c).map(|e| e.key.as_str()) {
            Some("td" | "th") => Mode::Cell,
            Some("tr") => Mode::Row,
            Some("tbody" | "thead" | "tfoot") => Mode::TableBody,
            Some("caption") => Mode::Caption,
            Some("colgroup") => Mode::ColumnGroup,
            Some("table") => Mode::Table,
            _ => self.template_modes.last().copied().unwrap_or(Mode::Body),
        }
    }

    fn start(&mut self, name: &str, tag: &Tag) -> Flow {
        let inert = self.top_inert();
        if let Some(top) = self.open.last().filter(|e| e.ns != Ns::Html && !inert) {
            let html_rules = match top.ip {
                Ip::Text => !matches!(name, "mglyph" | "malignmark"),
                Ip::Html | Ip::AnnotationHtml => true,
                Ip::None => top.key == "^annotation-xml" && name == "svg",
            };
            if !html_rules {
                // With copies reopened on top of the `<mi>`, html5ever's
                // current node is HTML, so its `<mglyph>` is HTML and what
                // follows may be in another namespace than the scan's.
                let desync = top.ip == Ip::Text && self.may_have_reopened();
                let ns = top.ns;
                self.desync |= desync;
                if breakout(name, tag) {
                    self.leave_foreign();
                    return self.html_start(name, tag);
                }
                self.push(name, ns, tag)?;
                if tag.self_closing {
                    self.pop();
                }
                return ControlFlow::Continue(());
            }
        }
        self.html_start(name, tag)
    }

    /// Pops SVG and MathML elements down to an HTML element or an
    /// integration point, as a breakout tag does. html5ever's loop doesn't
    /// stop at an `annotation-xml`, but it does at the HTML copies of
    /// pending formatting elements reopened on top of one (#1336: the scan
    /// popped the `annotation-xml` and the `math` under the copy).
    fn leave_foreign(&mut self) {
        while self
            .open
            .last()
            .is_some_and(|e| e.ns != Ns::Html && !matches!(e.ip, Ip::Text | Ip::Html))
            && !self.may_have_reopened()
        {
            self.pop();
        }
    }

    fn end(&mut self, name: &str) {
        if self.foreign() {
            if matches!(name, "br" | "p") {
                self.leave_foreign();
                return self.html_end(name);
            }
            // Text in a MathML text integration point may have opened the
            // pending formatting elements on top: then html5ever's current
            // node is HTML, and its in-body rules handle the end tag: an SVG
            // or MathML name matches no HTML element (`html_elem_named`),
            // so nothing closes (#1336), but a `</b>` or `</span>` may
            // close the copy or an HTML element below, with all above it.
            // Keeping all open errs high, except for raw text: if
            // html5ever did close an integration point, it's back in SVG
            // or MathML.
            if self.may_have_reopened() {
                self.desync = true;
                return;
            }
            // Close the innermost SVG or MathML element of that name, if
            // only SVG and MathML elements are above it: not the HTML
            // copies of pending formatting elements either, which aren't in
            // `open` (#1336: `<math><mtext><p><b></p><svg></math>` keeps
            // the `<svg>` open, as html5ever reaches the `<b>` first).
            let html = self.last(HTML);
            let copy = self
                .reopened
                .last()
                .copied()
                .filter(|_| self.segments.last().is_some_and(|s| s.count > 0));
            // With a copy open, html5ever may reach it and run its in-body
            // rules (a `</b>` adopts the copy and pops all above it, an
            // integration point too), which the scan doesn't follow.
            self.desync |= copy.is_some();
            match self.last_named(&format!("^{name}")) {
                Some(index)
                    if html.is_none_or(|h| index > h) && copy.is_none_or(|r| r <= index) =>
                {
                    self.pop_to(index)
                }
                // With no HTML element in `open`, html5ever's first HTML
                // element down from the top is the copy: its in-body rules
                // run there too (HTML Standard 13.2.6.5, "any other end
                // tag", step 6), and a `</i>` adopts the copy, popping the
                // `<svg>` above it. Keeping the `<svg>` current read the
                // HTML after it as SVG, and a breakout tag then popped
                // what html5ever keeps (#1815).
                _ if html.is_some() || copy.is_some() => self.html_end(name),
                _ => {}
            }
            return;
        }
        self.html_end(name);
    }

    fn html_start(&mut self, name: &str, tag: &Tag) -> Flow {
        match self.mode() {
            Mode::Body => self.body_start(name, tag),
            Mode::Table => self.table_start(name, tag),
            Mode::TableBody => self.table_body_start(name, tag),
            Mode::Row => self.row_start(name, tag),
            Mode::Cell => self.cell_start(name, tag),
            Mode::Caption => self.caption_start(name, tag),
            Mode::ColumnGroup => self.column_group_start(name, tag),
            Mode::Template => self.template_start(name, tag),
        }
    }

    fn html_end(&mut self, name: &str) {
        match self.mode() {
            Mode::Body => self.body_end(name),
            Mode::Table => self.table_end(name),
            Mode::TableBody => self.table_body_end(name),
            Mode::Row => self.row_end(name),
            Mode::Cell => self.cell_end(name),
            Mode::Caption => self.caption_end(name),
            Mode::ColumnGroup => self.column_group_end(name),
            Mode::Template => {
                if name == "template" {
                    self.template_end();
                }
            }
        }
    }

    /// The in-head rules, for the tags the other modes send there.
    fn head_start(&mut self, name: &str) -> Flow {
        match name {
            "template" => self.push_html(name),
            "title" | "noframes" | "style" | "noscript" => self.raw(name, Text::Raw),
            "script" => self.raw(name, Text::Script),
            // base, basefont, bgsound, link, meta: void.
            _ => ControlFlow::Continue(()),
        }
    }

    fn raw(&mut self, name: &str, text: Text) -> Flow {
        self.push_html(name)?;
        self.text = Some(text);
        ControlFlow::Continue(())
    }

    fn template_end(&mut self) {
        if let Some(template) = self.last_named("template") {
            self.pop_to(template);
            self.clear_to_marker();
            self.template_modes.pop();
        }
    }

    /// html5ever's `clear_active_formatting_to_marker`: drops the list's
    /// last segment, whichever element put its marker there.
    fn clear_to_marker(&mut self) {
        let segment = if self.segments.len() > 1 {
            self.segments.pop()
        } else {
            self.segments
                .first_mut()
                .map(|base| std::mem::replace(base, Segment::new(u64::MAX, 0)))
        };
        if let Some(segment) = segment {
            self.pending = self.pending.saturating_sub(segment.count);
        }
    }

    fn close_marker_in_scope(&mut self, name: &str, class: usize) {
        if let Some(index) = self.named_in_scope(name, class) {
            self.pop_to(index);
            self.clear_to_marker();
        }
    }

    fn body_start(&mut self, name: &str, tag: &Tag) -> Flow {
        match name {
            "html" | "body" | "frameset" | "head" | "caption" | "col" | "colgroup" | "frame"
            | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr" => ControlFlow::Continue(()),
            "base" | "basefont" | "bgsound" | "link" | "meta" | "noframes" | "script" | "style"
            | "template" | "title" => self.head_start(name),
            "address" | "article" | "aside" | "blockquote" | "center" | "details" | "dialog"
            | "dir" | "div" | "dl" | "fieldset" | "figcaption" | "figure" | "footer" | "header"
            | "hgroup" | "main" | "menu" | "nav" | "ol" | "p" | "search" | "section"
            | "summary" | "ul" | "pre" | "listing" | "table" => {
                self.close_p();
                if matches!(name, "pre" | "listing") {
                    self.lf_at = Some(tag.end);
                }
                self.push_html(name)
            }
            _ if heading(name) => {
                self.close_p();
                if self
                    .open
                    .last()
                    .is_some_and(|e| e.ns == Ns::Html && heading(&e.key))
                    && !self.top_inert()
                    && !self.may_have_reopened()
                {
                    self.pop();
                }
                self.push_html(name)
            }
            "form" => {
                let template = self.last_named("template").is_some();
                if self.form.is_some() && !template {
                    return ControlFlow::Continue(());
                }
                self.close_p();
                let index = self.open.len();
                let seq = self.seq;
                self.push_html(name)?;
                if !template {
                    self.form = Some((index, seq));
                }
                ControlFlow::Continue(())
            }
            "li" | "dd" | "dt" => {
                // Close the innermost `li` (or `dd`, `dt`) unless another
                // special element comes first.
                if let Some(e) = self.last(EXTRA_SPECIAL) {
                    let closes = self.open.get(e).is_some_and(|el| {
                        el.ns == Ns::Html
                            && if name == "li" {
                                el.key == "li"
                            } else {
                                matches!(el.key.as_str(), "dd" | "dt")
                            }
                    });
                    if closes {
                        self.pop_to(e);
                    }
                }
                self.close_p();
                self.push_html(name)
            }
            "plaintext" => {
                self.close_p();
                self.raw(name, Text::Plain)
            }
            "button" => {
                self.close_in_scope("button", SCOPE);
                self.push_reopening(name, Ns::Html, tag)
            }
            "a" => {
                if self.has_formatting("a") {
                    self.misnested_a();
                }
                self.push_reopening(name, Ns::Html, tag)
            }
            "nobr" => {
                // An inert `nobr` still on the list may be a live clone in
                // html5ever, which this adopts (#1754). html5ever also
                // adopts a pending `nobr` it opens again first (#1685); the
                // model leaves that copy pending and pushes over it. That
                // errs high in plain HTML (see
                // `a_nobr_start_tag_over_a_pending_copy_bounds_the_depth`),
                // but not inside an integration point (#1773). So an inert
                // entry adopts only when it's newer than the latest pending
                // copy: else `adopt` would take that copy's path, which
                // this arm keeps out of (#1754 self-review).
                let pending = self
                    .segments
                    .last()
                    .and_then(|s| s.pending.get("nobr"))
                    .and_then(|h| h.peek().copied())
                    .map(|(opened, ..)| opened);
                let inert = self
                    .inert_entry("nobr")
                    .and_then(|j| self.open.get(j))
                    .is_some_and(|e| pending.is_none_or(|opened| opened < e.seq));
                if self.named_in_scope("nobr", SCOPE).is_some() || inert {
                    self.adopt("nobr");
                }
                self.push_reopening(name, Ns::Html, tag)
            }
            // These open the pending formatting elements again, on top.
            "area" | "br" | "embed" | "img" | "image" | "keygen" | "wbr" => {
                self.reopen_at_top();
                ControlFlow::Continue(())
            }
            "param" | "source" | "track" => ControlFlow::Continue(()),
            "input" => {
                self.close_in_scope("select", SCOPE);
                self.reopen_at_top();
                ControlFlow::Continue(())
            }
            "hr" => {
                self.close_p();
                if self.named_in_scope("select", SCOPE).is_some() {
                    self.generate_implied_end(None);
                }
                ControlFlow::Continue(())
            }
            "textarea" | "iframe" | "noembed" | "noscript" => self.raw(name, Text::Raw),
            "xmp" => {
                self.close_p();
                self.reopen_at_top();
                self.raw(name, Text::Raw)
            }
            "select" => {
                if let Some(select) = self.named_in_scope("select", SCOPE) {
                    self.pop_to(select);
                    return ControlFlow::Continue(());
                }
                self.push_reopening(name, Ns::Html, tag)
            }
            "option" | "optgroup" => {
                if self.named_in_scope("select", SCOPE).is_some() {
                    self.generate_implied_end((name == "option").then_some("optgroup"));
                } else if self.top_is("option") && !self.may_have_reopened() {
                    self.pop();
                }
                self.push_reopening(name, Ns::Html, tag)
            }
            "rb" | "rtc" | "rp" | "rt" => {
                if self.named_in_scope("ruby", SCOPE).is_some() {
                    self.generate_implied_end(matches!(name, "rp" | "rt").then_some("rtc"));
                }
                self.push_html(name)
            }
            "math" | "svg" => {
                let ns = if name == "math" { Ns::Math } else { Ns::Svg };
                self.push_reopening(name, ns, tag)?;
                if tag.self_closing {
                    self.pop();
                }
                ControlFlow::Continue(())
            }
            _ => self.push_reopening(name, Ns::Html, tag),
        }
    }

    fn body_end(&mut self, name: &str) {
        match name {
            "address" | "article" | "aside" | "blockquote" | "button" | "center" | "details"
            | "dialog" | "dir" | "div" | "dl" | "fieldset" | "figcaption" | "figure" | "footer"
            | "header" | "hgroup" | "listing" | "main" | "menu" | "nav" | "ol" | "pre"
            | "search" | "section" | "select" | "summary" | "ul" | "dd" | "dt" => {
                self.close_in_scope(name, SCOPE)
            }
            "applet" | "marquee" | "object" => self.close_marker_in_scope(name, SCOPE),
            "form" => self.form_end(),
            "p" => {
                if self.named_in_scope("p", BUTTON_SCOPE).is_none() {
                    // html5ever opens an empty `<p>` to close: one level
                    // deeper, which `too_deep` reads from the peak.
                    self.note(1);
                }
                self.close_in_scope("p", BUTTON_SCOPE);
            }
            "li" => self.close_in_scope("li", LIST_SCOPE),
            _ if heading(name) => {
                if let Some(h) = self.last(HEADING) {
                    if self.in_scope(h, SCOPE) {
                        self.pop_to(h);
                    }
                }
            }
            _ if formatting(name) => {
                self.adopt(name);
            }
            // html5ever reads `</br>` as `<br>`, which opens the pending
            // formatting elements again, on top.
            "br" => self.reopen_at_top(),
            "body" | "html" => {}
            "template" => self.template_end(),
            _ => self.close_generic(name),
        }
    }

    /// "Any other end tag": the innermost element of that name, unless a
    /// special element comes first.
    fn close_generic(&mut self, name: &str) {
        let Some(index) = self.last_named(name) else {
            return;
        };
        if self.last(SPECIAL).is_some_and(|s| s > index) {
            return;
        }
        self.pop_to(index);
    }

    fn form_end(&mut self) {
        if self.last_named("template").is_some() {
            return self.close_in_scope("form", SCOPE);
        }
        let Some((index, seq)) = self.form.take() else {
            return;
        };
        if !self
            .open
            .get(index)
            .is_some_and(|e| e.seq == seq && !e.dead)
            || !self.in_scope(index, SCOPE)
        {
            return;
        }
        self.generate_implied_end(None);
        // html5ever removes just the form. Pending formatting elements it
        // opened again inside the form, on top or under a child, stay open
        // where they are, so the form's level stays, as an element no tag
        // closes by name, standing for them (review of #1354). Text or
        // elements after it find them open, so a next form keeps nothing.
        let reopened_inside = self.segments.last().is_some_and(|s| s.count > 0)
            && self.reopened.last().is_some_and(|&r| r > index);
        if reopened_inside {
            self.unname(index);
        } else if index.saturating_add(1) == self.open.len() {
            self.pop();
        } else if let Some(form) = self.open.get_mut(index) {
            form.dead = true;
        }
    }

    /// Turns `open[index]` into an element no tag names and no class
    /// holds: it still counts, and only a closer that pops past it, or
    /// the end, takes it off.
    fn unname(&mut self, index: usize) {
        let Some(elem) = self.open.get_mut(index) else {
            return;
        };
        // `last` and `last_named` skip it, and drop it from their stacks
        // once it's on top, which keeps this constant time.
        elem.key = String::from(UNNAMED);
    }

    /// Whether the list has a `name` formatting element after its last
    /// marker.
    fn has_formatting(&mut self, name: &str) -> bool {
        let Some(segment) = self.segments.last() else {
            return false;
        };
        let start = segment.start;
        let pending = segment.pending.get(name).is_some_and(|h| !h.is_empty());
        pending
            || self.last_named(name).is_some_and(|i| i >= start)
            || self.inert_entry(name).is_some()
    }

    /// html5ever's `handle_misnested_a_tags`: the adoption agency for `a`,
    /// then the latest `a` on the list after its last marker comes off the
    /// list and out of the stack, even when the agency left it there (a
    /// `<select>` stops it, #1359). What it holds stays open, so an open
    /// one stays counted, inert, until a closer pops below it. When 8 or
    /// more special elements stand above it, the agency stops with a clone
    /// above the 8th, still on the stack and the list, and only the
    /// original comes off. The model's `a` then stays open in its own slot,
    /// named and on the list, and counts in the clone's place, whether the
    /// clone is open or pending: once a closer pops the model's `a`, it is
    /// pending too.
    fn misnested_a(&mut self) {
        let Some(start) = self.segments.last().map(|s| s.start) else {
            return;
        };
        let open = self
            .last_named("a")
            .filter(|&i| i >= start)
            .and_then(|i| Some((i, self.open.get(i)?.seq)));
        let pending = self
            .segments
            .last()
            .and_then(|s| s.pending.get("a"))
            .and_then(|h| h.peek().copied());
        let adoption = self.adopt("a");
        match (open, pending) {
            // The clone took the list entry: removing "that element" finds
            // nothing (#1645).
            _ if adoption == Adoption::Cloned => {}
            (Some((index, seq)), p) if p.is_none_or(|(opened, ..)| opened < seq) => {
                if let Some(elem) = self.open.get_mut(index).filter(|e| e.seq == seq) {
                    elem.entry = None;
                    self.make_inert(index, index.saturating_add(1));
                }
            }
            (_, Some(latest)) => {
                let mut taken = adoption == Adoption::CopyClosed;
                if let Some(segment) = self.segments.last_mut() {
                    if let Some(heap) = segment.pending.get("a") {
                        if !taken && heap.peek() == Some(&latest) {
                            segment.take_pending("a");
                            self.pending = self.pending.saturating_sub(1);
                            taken = true;
                        }
                    }
                }
                // Its copy may hold elements still open: it counts until
                // they close. The lowest copy errs high (and so does
                // counting it after the adoption closed it, #1645).
                if let Some(at) = self
                    .reopened
                    .first()
                    .copied()
                    .filter(|&c| taken && c < self.open.len())
                {
                    let mut n = 1usize;
                    while let Some(&(_, m)) = self.removed_copies.last().filter(|&&(a, _)| a >= at)
                    {
                        self.removed_copies.pop();
                        n = n.saturating_add(m);
                    }
                    self.removed_copies.push((at, n));
                    self.desync = true;
                    self.removed = self.removed.saturating_add(1);
                }
            }
            _ => {}
        }
    }

    /// What html5ever may have popped from `open[from..]`: it stays counted
    /// but inert. Formatting elements among them stay on the list, so if
    /// html5ever popped them they're pending, and the next reconstruct
    /// point opens them again: counted both ways, which errs high. So are
    /// copies opened again among them.
    fn popped_inert(&mut self, from: usize) {
        self.make_inert(from, self.open.len());
        let seq = self.seq;
        for index in from..self.open.len() {
            let Some(elem) = self.open.get_mut(index) else {
                break;
            };
            let Some((at, id)) = elem.entry.take() else {
                continue;
            };
            let elem = &*elem;
            if let Some(segment) = self.segments.get_mut(at).filter(|s| s.id == id) {
                segment.add_pending(elem, seq);
                self.pending = self.pending.saturating_add(1);
            }
        }
        self.not_yet = true;
    }

    /// How many special elements html5ever's stack holds in `open[from..]`,
    /// up to 8, or `None` when the model can't tell: a dead form, an
    /// unnamed or an inert one there may or may not be on it (#1645 review).
    /// It looks at most [`SPECIALS_LOOKED_AT`] of them, so a run of dead
    /// ones costs a closer no more than that; past it, it can't tell either.
    fn live_specials_from(&self, from: usize) -> Option<usize> {
        let Some(stack) = self.class.get(SPECIAL) else {
            return Some(0);
        };
        let mut live = 0;
        let mut unsure = false;
        for &j in stack.iter().rev().take(SPECIALS_LOOKED_AT) {
            if live >= 8 {
                return Some(live);
            }
            if j < from {
                return (!unsure).then_some(live);
            }
            let alive = self
                .open
                .get(j)
                .is_some_and(|e| !e.dead && e.key != UNNAMED);
            if alive && !self.is_inert(j) {
                live += 1;
            } else {
                unsure = true;
            }
        }
        // Every special looked at, or 8 live ones found.
        let all = stack.len() <= SPECIALS_LOOKED_AT;
        (live >= 8 || (all && !unsure)).then_some(live)
    }

    /// The adoption agency for an inert `open[j]` still on the list
    /// (#1754): html5ever may hold a clone of it somewhere above, moved
    /// over special elements by an earlier adoption, or may have taken it
    /// off the list. The model can't tell which, nor where the clone is, so
    /// it takes the sides that err high: what is above the last special
    /// element stays counted but inert (the adoption popped it, an `<svg>`
    /// there among it, which the scan would otherwise keep current), and
    /// unless fewer than 8 specials stand above `open[j]` with no scope
    /// boundary, the element stays pending too, for a clone left on the
    /// list after 8 rounds. Otherwise the clone went off the list. Reads
    /// as `Cloned` to the caller: there's nothing more to remove.
    ///
    /// With 8 or more live specials above `open[j]`, html5ever stops after
    /// its 8 rounds and keeps what is above the 8th special open: only what
    /// isn't special up to it stays counted but inert, as for an open
    /// element ([`Depth::inert_up_to_eighth_special`]). Making the rest inert
    /// let a later `</div>` skip the specials past [`SPECIALS_LOOKED_AT`]
    /// and close a lower one (#1806 review). The clone stays on the stack
    /// and the list, so `open[j]` keeps its entry, still inert, and the next
    /// end tag adopts it again; leaving it pending made that end tag take a
    /// `<math>` html5ever keeps current as popped (#1806 self-review).
    fn adopt_inert(&mut self, j: usize) -> Adoption {
        let top = self.last(SPECIAL).filter(|&s| s > j);
        let scope = self.last(SCOPE).filter(|&s| s > j);
        let specials = self.live_specials_from(j);
        if specials.is_some_and(|n| n >= 8) {
            self.inert_up_to_eighth_special(j);
            return Adoption::Cloned;
        }
        let sure = scope.is_none() && specials.is_some();
        let entry = self.open.get_mut(j).and_then(|e| e.entry.take());
        if let Some((at, id)) = entry.filter(|_| !sure) {
            if let Some(elem) = self.open.get(j) {
                if let Some(segment) = self.segments.get_mut(at).filter(|s| s.id == id) {
                    segment.add_pending(elem, self.seq);
                    self.pending = self.pending.saturating_add(1);
                    self.not_yet = true;
                }
            }
        }
        if let Some(top) = top {
            self.inert_but_specials(j, top);
        }
        self.popped_inert(top.unwrap_or(j).saturating_add(1));
        Adoption::Cloned
    }

    /// An adoption stopped after 8 rounds: each round took what isn't
    /// special between the formatting element and that round's furthest
    /// block off html5ever's stack (#1645 self-review: a later `</span>`
    /// found such a `<span>` live and closed a `<sub>` html5ever kept). So
    /// what isn't special in `open[from..]`, up to the 8th special
    /// element, stays counted but inert. The specials stay live.
    fn inert_up_to_eighth_special(&mut self, from: usize) {
        let mut specials = [0usize; 8];
        let mut found = 0;
        if let Some(stack) = self.class.get(SPECIAL) {
            let first = stack.partition_point(|&j| j < from);
            for (slot, &j) in specials.iter_mut().zip(stack.iter().skip(first)) {
                *slot = j;
                found += 1;
            }
        }
        let mut lo = from;
        for &j in specials.iter().take(found) {
            self.make_inert(lo, j);
            lo = j.saturating_add(1);
        }
    }

    /// The entries the adoption agency's inner loop takes off the list, for
    /// an adoption whose formatting element is just under `open[from]`.
    /// Each outer round counts the elements under its furthest block, the
    /// first special element above the formatting element (or its clone),
    /// and takes a formatting element more than 3 under it off the list,
    /// then off the stack (HTML Standard 13.2.6.4.7, "adoption agency
    /// algorithm", inner loop steps 4.3 to 4.5); the outer loop runs at
    /// most 8 rounds, one per special element. The model keeps such an
    /// element counted but inert, and with its entry, a later end tag for
    /// it adopted it ([`Depth::adopt_inert`]), making what html5ever keeps
    /// above the last special inert, so a closer skipped that and closed a
    /// lower element of its name (#1813). So its entry goes.
    ///
    /// Only where html5ever certainly dropped it: the count takes only the
    /// elements html5ever's stack certainly holds (not inert, dead or
    /// unnamed). The copies html5ever opened again, which `open` leaves
    /// out, only add to it, and so does a special element `open` holds and
    /// html5ever doesn't (its round's furthest block is then higher). The
    /// clones an earlier adoption left in inert ranges aren't counted, so a
    /// count can come out short and keep an entry html5ever dropped: that
    /// entry behaves as it did before #1813 (random oracle runs found no
    /// input where that makes the estimate low). Inert ranges are skipped
    /// whole, and what this passes over the caller makes inert, so each
    /// element is looked at once while it is live.
    fn drop_far_entries(&mut self, from: usize) {
        let mut blocks = [0usize; 8];
        let mut found = 0;
        if let Some(stack) = self.class.get(SPECIAL) {
            let first = stack.partition_point(|&j| j < from);
            for (slot, &j) in blocks.iter_mut().zip(stack.iter().skip(first)) {
                *slot = j;
                found += 1;
            }
        }
        let mut lo = from;
        for &block in blocks.iter().take(found) {
            let mut under = 0usize;
            let mut j = block;
            while j > lo {
                j = j.saturating_sub(1);
                let k = self.inert.partition_point(|&(start, _)| start <= j);
                if let Some(&(start, end)) = k.checked_sub(1).and_then(|k| self.inert.get(k)) {
                    if end > j {
                        j = start.max(lo);
                        continue;
                    }
                }
                let Some(elem) = self.open.get_mut(j) else {
                    break;
                };
                if elem.dead || elem.key == UNNAMED {
                    continue;
                }
                if under >= 3 {
                    elem.entry = None;
                }
                under = under.saturating_add(1);
            }
            lo = block.saturating_add(1);
        }
    }

    /// Where the copy of a pending element popped at `popped` is: just
    /// under `open[r]`, the first place reopened since the pop (a later
    /// place holds only copies of what was popped after it), if the
    /// reconstruct point opened the copies.
    fn reopened_copy(&self, popped: u64) -> Option<usize> {
        let after_pop = self.open.partition_point(|e| e.seq < popped);
        self.reopened
            .iter()
            .copied()
            .find(|&r| after_pop <= r)
            .filter(|_| !self.not_yet)
    }

    /// The adoption agency for `</name>` (and `<a>`, `<nobr>`), as far as the
    /// estimate follows it: see [`Adoption`].
    fn adopt(&mut self, name: &str) -> Adoption {
        let Some(start) = self.segments.last().map(|s| s.start) else {
            return Adoption::Done;
        };
        let open = self.last_named(name).filter(|&i| i >= start);
        let open_seq = open.and_then(|i| self.open.get(i)).map(|e| e.seq);
        let latest_pending = self
            .segments
            .last()
            .and_then(|s| s.pending.get(name))
            .and_then(|h| h.peek().copied());
        if let Some(j) = self.inert_entry(name) {
            let seq = self.open.get(j).map_or(0, |e| e.seq);
            if latest_pending.is_none_or(|(opened, ..)| opened < seq) {
                return self.adopt_inert(j);
            }
        }
        if let Some((opened, popped, ..)) = latest_pending {
            if open_seq.is_none_or(|s| s < opened) {
                // Not in the stack, unless html5ever opened it again. Then
                // it's gone from the list if nothing special has opened
                // since, so the adoption agency just popped it.
                let last_special = self.last(SPECIAL);
                let special = last_special.and_then(|s| self.open.get(s)).map(|e| e.seq);
                // Opened again under `open[r]`, with nothing special above
                // the copy: no furthest block either (#1336: a `<math>`
                // the model kept open over the copy made the HTML after
                // it MathML, and a breakout then popped it all).
                // The copy is at the first place reopened since the pop: a
                // later place holds only copies of what was popped after it.
                let after_pop = self.open.partition_point(|e| e.seq < popped);
                let copy = self.reopened_copy(popped);
                let copy_at = copy.filter(|&r| last_special.is_none_or(|s| s < r));
                if special.is_none_or(|s| s < popped) || copy_at.is_some() {
                    // If html5ever opened it again, it popped everything
                    // opened after it too. The model can't tell where that
                    // was among what opened since the pop, unless it knows
                    // where the copy went, so all of that stays counted but
                    // inert. `open` is in `seq` order.
                    let from = copy_at.unwrap_or(after_pop);
                    // A scope boundary above the copy (the `<mi>` of
                    // `<math><mi>`, a cell) leaves it out of scope, and
                    // html5ever ignores the end tag (#1745). As for a copy
                    // under specials below: a boundary the model keeps
                    // inert may be gone, so then it takes both sides that
                    // err high, counted but inert above, and still pending.
                    // With no copy, html5ever drops the entry without a
                    // scope check. A copy whose place the model lost (a
                    // formatting element gone pending since, `not_yet`) is
                    // somewhere above `after_pop`, so a boundary there may
                    // be under it or over it: it takes both sides, as for
                    // an inert one (#1745 self-review).
                    let unplaced = copy.is_none()
                        && self.not_yet
                        && self.reopened.iter().any(|&r| after_pop <= r);
                    let scope = (copy_at.is_some() || unplaced)
                        .then(|| self.last(SCOPE).filter(|&s| s >= from))
                        .flatten();
                    if copy_at.is_some() && scope.is_some_and(|s| !self.is_inert(s)) {
                        return Adoption::Done;
                    }
                    self.popped_inert(from);
                    if scope.is_some() {
                        return Adoption::Cloned;
                    }
                    if let Some(segment) = self.segments.last_mut() {
                        segment.take_pending(name);
                        self.pending = self.pending.saturating_sub(1);
                    }
                } else if let Some((r, top)) = copy.zip(last_special) {
                    // The copy is open under special elements (#1645). Out
                    // of scope (a table above it), html5ever leaves it all.
                    // Else, as for an open `name` below, each round moves
                    // its clone above the next special element. Past the
                    // last, the clone goes off the stack and the list with
                    // all above that element (a `<svg>` the scan kept
                    // current). After 8 rounds the clone stays on the list,
                    // so it stays pending.
                    //
                    // When the model can't tell which (an inert scope
                    // boundary or last special, which html5ever may have
                    // popped, or specials it may not hold), it takes both
                    // sides that err high (#1645 review): what is above the
                    // last special stays counted but inert, so an `<svg>`
                    // there is no longer current, and the copy stays
                    // pending, so it opens again at the next reconstruct
                    // point. That reads as `Cloned` to the caller.
                    let scope = self.last(SCOPE).filter(|&s| s >= r);
                    if scope.is_some_and(|s| !self.is_inert(s)) {
                        return Adoption::Done;
                    }
                    let unsure = scope.is_some() || self.is_inert(top);
                    match self.live_specials_from(r) {
                        Some(n) if n >= 8 && !unsure => {
                            self.drop_far_entries(r);
                            self.inert_up_to_eighth_special(r);
                            return Adoption::Cloned;
                        }
                        Some(_) if !unsure => {
                            self.drop_far_entries(r);
                            self.inert_but_specials(r, top);
                            self.popped_inert(top.saturating_add(1));
                            if let Some(segment) = self.segments.last_mut() {
                                segment.take_pending(name);
                                self.pending = self.pending.saturating_sub(1);
                            }
                            return Adoption::CopyClosed;
                        }
                        _ => {
                            self.inert_but_specials(r, top);
                            self.popped_inert(top.saturating_add(1));
                            return Adoption::Cloned;
                        }
                    }
                }
                return Adoption::Done;
            }
        }
        let Some(index) = open else {
            self.close_generic(name);
            return Adoption::Done;
        };
        if !self.in_scope(index, SCOPE) {
            return Adoption::Done;
        }
        // A special element above it is a furthest block: html5ever moves
        // things around without making the stack deeper. Leave it all open.
        // Each of its 8 rounds moves the clone above the next special
        // element; past the last, the clone goes off the stack and the list
        // with everything above that special element. Then nothing opens
        // the clone again, and no closer finds what went with it.
        if let Some(top) = self.last(SPECIAL).filter(|&s| s > index) {
            let specials = self.class.get(SPECIAL).map_or(0, |stack| {
                stack
                    .len()
                    .saturating_sub(stack.partition_point(|&j| j <= index))
            });
            self.drop_far_entries(index.saturating_add(1));
            if specials < 8 {
                if let Some(elem) = self.open.get_mut(index) {
                    elem.entry = None;
                }
                // Between it and the furthest block, html5ever takes what
                // isn't a formatting element off the stack, and the others
                // may go or be replaced (#1336: a later `</span>` found
                // such a `<span>` live and closed what opened since).
                self.inert_but_specials(index, top);
                self.popped_inert(top.saturating_add(1));
                return Adoption::Done;
            }
            self.inert_up_to_eighth_special(index.saturating_add(1));
            return Adoption::Cloned;
        }
        // Off the list, so not pending.
        if let Some(elem) = self.open.get_mut(index) {
            elem.entry = None;
        }
        self.pop_to(index);
        Adoption::Done
    }

    fn table_start(&mut self, name: &str, tag: &Tag) -> Flow {
        match name {
            "caption" | "colgroup" | "tbody" | "tfoot" | "thead" => {
                self.clear_to(&["table", "template"]);
                self.push_html(name)
            }
            "col" => {
                self.clear_to(&["table", "template"]);
                self.push_html("colgroup")
            }
            "td" | "th" | "tr" => {
                self.clear_to(&["table", "template"]);
                self.push_html("tbody")?;
                self.html_start(name, tag)
            }
            "table" => {
                let Some(table) = self.named_in_scope("table", TABLE_SCOPE) else {
                    return ControlFlow::Continue(());
                };
                self.pop_to(table);
                self.html_start(name, tag)
            }
            "style" | "script" | "template" => self.head_start(name),
            // A form goes in and out at once, one level deeper while it's
            // in; it still sets the pointer.
            "form" => {
                if self.form.is_none() && self.last_named("template").is_none() {
                    self.check(1)?;
                    self.form = Some((usize::MAX, self.seq));
                    self.seq = self.seq.saturating_add(1);
                }
                ControlFlow::Continue(())
            }
            // A hidden input goes in and out. Any other is foster
            // parented by the in-body rules, which close a select open in
            // scope: left open, it would hold what html5ever puts under the
            // table, and an end tag closing it could close those too.
            "input" if tag.hidden => ControlFlow::Continue(()),
            _ => self.body_start(name, tag),
        }
    }

    fn table_end(&mut self, name: &str) {
        match name {
            "table" => self.close_in_scope("table", TABLE_SCOPE),
            "body" | "caption" | "col" | "colgroup" | "html" | "tbody" | "td" | "tfoot" | "th"
            | "thead" | "tr" => {}
            "template" => self.template_end(),
            _ => self.body_end(name),
        }
    }

    fn table_body_in_scope(&mut self) -> bool {
        ["tbody", "thead", "tfoot"]
            .iter()
            .any(|n| self.named_in_scope(n, TABLE_SCOPE).is_some())
    }

    fn table_body_start(&mut self, name: &str, tag: &Tag) -> Flow {
        match name {
            "tr" => {
                self.clear_to(&["tbody", "tfoot", "thead", "template"]);
                self.push_html(name)
            }
            "td" | "th" => {
                self.clear_to(&["tbody", "tfoot", "thead", "template"]);
                self.push_html("tr")?;
                self.html_start(name, tag)
            }
            "caption" | "col" | "colgroup" | "tbody" | "tfoot" | "thead" => {
                if !self.table_body_in_scope() {
                    return ControlFlow::Continue(());
                }
                self.clear_to(&["tbody", "tfoot", "thead", "template"]);
                self.pop();
                self.html_start(name, tag)
            }
            _ => self.table_start(name, tag),
        }
    }

    fn table_body_end(&mut self, name: &str) {
        match name {
            "tbody" | "tfoot" | "thead" => {
                if self.named_in_scope(name, TABLE_SCOPE).is_some() {
                    self.clear_to(&["tbody", "tfoot", "thead", "template"]);
                    self.pop();
                }
            }
            "table" => {
                if self.table_body_in_scope() {
                    self.clear_to(&["tbody", "tfoot", "thead", "template"]);
                    self.pop();
                    self.html_end(name);
                }
            }
            "body" | "caption" | "col" | "colgroup" | "html" | "td" | "th" | "tr" => {}
            _ => self.table_end(name),
        }
    }

    fn row_start(&mut self, name: &str, tag: &Tag) -> Flow {
        match name {
            "td" | "th" => {
                self.clear_to(&["tr", "template"]);
                self.push_html(name)
            }
            "caption" | "col" | "colgroup" | "tbody" | "tfoot" | "thead" | "tr" => {
                if self.named_in_scope("tr", TABLE_SCOPE).is_none() {
                    return ControlFlow::Continue(());
                }
                self.clear_to(&["tr", "template"]);
                self.pop();
                self.html_start(name, tag)
            }
            _ => self.table_start(name, tag),
        }
    }

    fn row_end(&mut self, name: &str) {
        match name {
            "tr" | "table" | "tbody" | "tfoot" | "thead" => {
                if name != "tr"
                    && name != "table"
                    && self.named_in_scope(name, TABLE_SCOPE).is_none()
                {
                    return;
                }
                if self.named_in_scope("tr", TABLE_SCOPE).is_none() {
                    return;
                }
                self.clear_to(&["tr", "template"]);
                self.pop();
                if name != "tr" {
                    self.html_end(name);
                }
            }
            "body" | "caption" | "col" | "colgroup" | "html" | "td" | "th" => {}
            _ => self.table_end(name),
        }
    }

    fn close_cell(&mut self) {
        if let Some(cell) = self.last(CELL) {
            self.pop_to(cell);
            self.clear_to_marker();
        }
    }

    fn cell_start(&mut self, name: &str, tag: &Tag) -> Flow {
        match name {
            "caption" | "col" | "colgroup" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr" => {
                let cell = self.last(CELL);
                if cell.is_none_or(|c| !self.in_scope(c, TABLE_SCOPE)) {
                    return ControlFlow::Continue(());
                }
                self.close_cell();
                self.html_start(name, tag)
            }
            _ => self.body_start(name, tag),
        }
    }

    fn cell_end(&mut self, name: &str) {
        match name {
            "td" | "th" => self.close_marker_in_scope(name, TABLE_SCOPE),
            "body" | "caption" | "col" | "colgroup" | "html" => {}
            "table" | "tbody" | "tfoot" | "thead" | "tr" => {
                if self.named_in_scope(name, TABLE_SCOPE).is_some() {
                    self.close_cell();
                    self.html_end(name);
                }
            }
            _ => self.body_end(name),
        }
    }

    fn caption_start(&mut self, name: &str, tag: &Tag) -> Flow {
        match name {
            "caption" | "col" | "colgroup" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr" => {
                let Some(caption) = self.named_in_scope("caption", TABLE_SCOPE) else {
                    return ControlFlow::Continue(());
                };
                self.pop_to(caption);
                self.clear_to_marker();
                self.html_start(name, tag)
            }
            _ => self.body_start(name, tag),
        }
    }

    fn caption_end(&mut self, name: &str) {
        match name {
            "caption" | "table" => {
                let Some(caption) = self.named_in_scope("caption", TABLE_SCOPE) else {
                    return;
                };
                self.pop_to(caption);
                self.clear_to_marker();
                if name == "table" {
                    self.html_end(name);
                }
            }
            "body" | "col" | "colgroup" | "html" | "tbody" | "td" | "tfoot" | "th" | "thead"
            | "tr" => {}
            _ => self.body_end(name),
        }
    }

    fn column_group_start(&mut self, name: &str, tag: &Tag) -> Flow {
        match name {
            "col" | "html" => ControlFlow::Continue(()),
            "template" => self.head_start(name),
            _ => {
                if !self.top_is("colgroup") {
                    return ControlFlow::Continue(());
                }
                self.pop();
                self.html_start(name, tag)
            }
        }
    }

    fn column_group_end(&mut self, name: &str) {
        match name {
            "colgroup" => {
                if self.top_is("colgroup") {
                    self.pop();
                }
            }
            "col" => {}
            "template" => self.template_end(),
            _ => {
                if self.top_is("colgroup") {
                    self.pop();
                    self.html_end(name);
                }
            }
        }
    }

    fn template_start(&mut self, name: &str, tag: &Tag) -> Flow {
        let mode = match name {
            "base" | "basefont" | "bgsound" | "link" | "meta" | "noframes" | "script" | "style"
            | "template" | "title" => return self.head_start(name),
            "caption" | "colgroup" | "tbody" | "tfoot" | "thead" => Mode::Table,
            "col" => Mode::ColumnGroup,
            "tr" => Mode::TableBody,
            "td" | "th" => Mode::Row,
            _ => Mode::Body,
        };
        if let Some(current) = self.template_modes.last_mut() {
            *current = mode;
        }
        self.html_start(name, tag)
    }
}

/// At most how many character tokens html5ever's tokenizer makes of `text`
/// in its data state (#2170). It hands a run of text over as one token up
/// to the next `\r`, `\0`, `&` or `<`, and up to the next `\n` too where it
/// has no SIMD fast path (html5ever 0.40's `tokenizer/mod.rs`,
/// `states::Data`). Each of those bytes can make up to three: its own (a
/// character reference's text for `&`, the `<` that starts no tag), the one
/// character the tokenizer reads alone after it (after a `\r`, or one it
/// consumes again), and the run after that. The tree builder's in-body
/// rules don't split a token at whitespace (`rules.rs`, `InBody`, any
/// `Characters`), and neither do cells, captions, templates or the table
/// text it fosters, so a run between those bytes is one token whatever it
/// holds. A linear pass over the bytes.
fn text_tokens(text: &str) -> usize {
    let breaks = text
        .bytes()
        .filter(|b| matches!(b, b'\n' | b'\r' | b'\0' | b'&' | b'<'))
        .count();
    breaks.saturating_mul(3).saturating_add(1)
}

/// How many character tokens html5ever's tokenizer makes of the text of a
/// CDATA section (#2202 review). Its `CdataSection` state (html5ever 0.40's
/// `tokenizer/mod.rs`) gathers the text and hands it over at the end, but
/// at each NUL it hands over what it has and the NUL as one more token.
fn cdata_tokens(text: &str) -> usize {
    let nuls = text.bytes().filter(|&b| b == b'\0').count();
    nuls.saturating_mul(2).saturating_add(1)
}

/// How many tags `text` holds: `<` and a letter.
fn tags_in(text: &str) -> usize {
    text.as_bytes()
        .windows(2)
        .filter(|w| matches!(w, [b'<', next] if next.is_ascii_alphabetic()))
        .count()
}

/// How many start and end tags `text` has: `<` or `</` before a letter.
fn markup_in(text: &str) -> usize {
    let bytes = text.as_bytes();
    bytes
        .iter()
        .enumerate()
        .filter(|&(at, &b)| {
            let next = at.saturating_add(1);
            let name = if bytes.get(next) == Some(&b'/') {
                next.saturating_add(1)
            } else {
                next
            };
            b == b'<' && bytes.get(name).is_some_and(u8::is_ascii_alphabetic)
        })
        .count()
}

/// Whether `text` has `</name` at `at`, followed by what ends a tag name.
fn closer_at(text: &str, at: usize, name: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.get(at..at.saturating_add(2)) == Some(b"</")
        && text
            .get(at.saturating_add(2)..)
            .is_some_and(|r| r.starts_with(name))
        && bytes
            .get(at.saturating_add(2).saturating_add(name.len()))
            .is_some_and(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b'>'))
}

/// Where the raw text or RCDATA of a `name` element ends in `text` (lower
/// case): at its own closing tag.
fn raw_text_end(text: &str, name: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(at) = text.get(from..).and_then(|r| r.find("</")) {
        let at = from.saturating_add(at);
        if closer_at(text, at, name) {
            return Some(at);
        }
        from = at.saturating_add(1);
    }
    None
}

/// Where script data ends in `text` (lower case), following the tokenizer's
/// escaped and double-escaped states: only in the double-escaped one (after
/// `<!--` and then `<script`) does `</script>` not end it.
fn script_end(text: &str) -> Option<usize> {
    #[derive(PartialEq)]
    enum State {
        Data,
        Escaped,
        DoubleEscaped,
    }
    let bytes = text.as_bytes();
    let opens_script = |at: usize| {
        text.get(at..).is_some_and(|r| r.starts_with("<script"))
            && bytes
                .get(at.saturating_add(7))
                .is_some_and(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b'>'))
    };
    let mut state = State::Data;
    let mut dashes = 0usize;
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        match state {
            State::Data => {
                if text.get(i..).is_some_and(|r| r.starts_with("<!--")) {
                    state = State::Escaped;
                    dashes = 2;
                    i = i.saturating_add(4);
                    continue;
                }
                if closer_at(text, i, "script") {
                    return Some(i);
                }
            }
            State::Escaped | State::DoubleEscaped => match b {
                b'-' => dashes = dashes.saturating_add(1),
                b'>' if dashes >= 2 => {
                    state = State::Data;
                    dashes = 0;
                }
                b'<' => {
                    dashes = 0;
                    if state == State::Escaped {
                        if closer_at(text, i, "script") {
                            return Some(i);
                        }
                        if opens_script(i) {
                            state = State::DoubleEscaped;
                            i = i.saturating_add(7);
                            continue;
                        }
                    } else if closer_at(text, i, "script") {
                        state = State::Escaped;
                        i = i.saturating_add(8);
                        continue;
                    }
                }
                _ => dashes = 0,
            },
        }
        i = i.saturating_add(1);
    }
    None
}

/// Reads the tag whose name ends at `i` up to just past its `>`, skipping
/// attributes the way html5ever's tokenizer does, quoted values whole.
/// `None` if the input ends first.
fn tag_end(bytes: &[u8], mut i: usize) -> Option<Tag> {
    let space = |b: &u8| b.is_ascii_whitespace();
    let mut tag = Tag::default();
    let mut encoding_seen = false;
    let mut type_seen = false;
    loop {
        let mut slash = false;
        while let Some(&b) = bytes.get(i) {
            if space(&b) {
                slash = false;
            } else if b == b'/' {
                slash = true;
            } else {
                break;
            }
            i = i.saturating_add(1);
        }
        if *bytes.get(i)? == b'>' {
            tag.end = i.checked_add(1)?;
            tag.self_closing = slash;
            return Some(tag);
        }
        // An attribute name: its first character may be anything, `=` too.
        let name_start = i;
        i = i.saturating_add(1);
        while bytes
            .get(i)
            .is_some_and(|b| !space(b) && !matches!(b, b'/' | b'>' | b'='))
        {
            i = i.saturating_add(1);
        }
        let name = bytes.get(name_start..i).unwrap_or_default();
        while bytes.get(i).is_some_and(space) {
            i = i.saturating_add(1);
        }
        let mut value: &[u8] = &[];
        if bytes.get(i) == Some(&b'=') {
            i = i.saturating_add(1);
            while bytes.get(i).is_some_and(space) {
                i = i.saturating_add(1);
            }
            match *bytes.get(i)? {
                q @ (b'"' | b'\'') => {
                    let start = i.saturating_add(1);
                    let len = bytes.get(start..)?.iter().position(|b| *b == q)?;
                    value = bytes
                        .get(start..start.saturating_add(len))
                        .unwrap_or_default();
                    i = start.saturating_add(len).saturating_add(1);
                }
                b'>' => {}
                _ => {
                    let start = i;
                    while bytes.get(i).is_some_and(|b| !space(b) && *b != b'>') {
                        i = i.saturating_add(1);
                    }
                    value = bytes.get(start..i).unwrap_or_default();
                }
            }
        }
        // Duplicates too: html5ever compares them before it drops them.
        tag.attrs = tag.attrs.saturating_add(1);
        tag.bytes = tag
            .bytes
            .saturating_add(name.len())
            .saturating_add(value.len());
        tag.value_cost = tag.value_cost.saturating_add(Run::of(value).cost());
        tag.sig = tag.sig.wrapping_add(attr_sig(name, value));
        if [&b"color"[..], b"face", b"size"]
            .iter()
            .any(|n| name.eq_ignore_ascii_case(n))
        {
            tag.font = true;
        }
        if name.eq_ignore_ascii_case(b"encoding") && !encoding_seen {
            encoding_seen = true;
            // html5ever compares the value after decoding character
            // references. Guessing HTML for any value with one let the scan
            // follow the HTML rules where html5ever was in MathML, which
            // can close what MathML keeps open (#1336).
            let decoded = decode_ascii(value);
            tag.html_encoding = decoded.eq_ignore_ascii_case(b"text/html")
                || decoded.eq_ignore_ascii_case(b"application/xhtml+xml");
        }
        if name.eq_ignore_ascii_case(b"type") && !type_seen {
            type_seen = true;
            tag.hidden = decode_ascii(value).eq_ignore_ascii_case(b"hidden");
        }
    }
}

/// An attribute value as html5ever decodes its character references, as
/// far as comparing it with an ASCII word goes: what isn't ASCII becomes a
/// 0. Numeric references are decoded, and of the named ones only `&sol;`
/// and `&plus;`, since no other stands for an ASCII letter, `/` or `+`
/// (`&fjlig;` stands for `fj`, which no word compared here holds; checked
/// against web_atoms 0.3.0's table, the one html5ever 0.40 uses). A `&`
/// that starts no reference stays, and spells none of those words either.
fn decode_ascii(value: &[u8]) -> Vec<u8> {
    let mut letters = Vec::new();
    let mut i = 0;
    while let Some(&b) = value.get(i) {
        i = i.saturating_add(1);
        if b != b'&' {
            letters.push(b);
            continue;
        }
        let named = [(&b"sol;"[..], b'/'), (b"plus;", b'+')]
            .into_iter()
            .find(|(name, _)| value.get(i..).is_some_and(|rest| rest.starts_with(name)));
        if let Some((name, letter)) = named {
            letters.push(letter);
            i = i.saturating_add(name.len());
            continue;
        }
        if value.get(i) != Some(&b'#') {
            letters.push(b);
            continue;
        }
        let hex = value
            .get(i.saturating_add(1))
            .is_some_and(|b| matches!(b, b'x' | b'X'));
        let start = i.saturating_add(if hex { 2 } else { 1 });
        let mut end = start;
        let mut code: u32 = 0;
        while let Some(d) = value
            .get(end)
            .and_then(|&d| char::from(d).to_digit(if hex { 16 } else { 10 }))
        {
            code = code
                .saturating_mul(if hex { 16 } else { 10 })
                .saturating_add(d);
            end = end.saturating_add(1);
        }
        if end == start {
            // No digits: html5ever leaves `&#` as it is.
            letters.push(b);
            continue;
        }
        // A 0 (U+FFFD to html5ever) and anything not ASCII spell no word.
        letters.push(u8::try_from(code).ok().filter(u8::is_ascii).unwrap_or(0));
        i = if value.get(end) == Some(&b';') {
            end.saturating_add(1)
        } else {
            end
        };
    }
    letters
}

/// Whether `open[j]` is in one of the sorted, disjoint `ranges`.
fn is_inert(ranges: &[(usize, usize)], j: usize) -> bool {
    let k = ranges.partition_point(|&(from, _)| from <= j);
    k.checked_sub(1)
        .and_then(|k| ranges.get(k))
        .is_some_and(|&(_, to)| to > j)
}

/// Where a comment whose body starts `tail` ends, just past its `-->` or
/// `--!>`, whichever comes first (WHATWG HTML 13.2.5.43-52). One forward
/// pass: each `--` is looked at once, so many short comments cost linear
/// time (#1273 round 2).
fn comment_end(tail: &str) -> Option<usize> {
    let bytes = tail.as_bytes();
    let mut from = 0;
    while let Some(rel) = tail.get(from..).and_then(|rest| rest.find("--")) {
        let at = from.saturating_add(rel);
        let after = bytes.get(at.saturating_add(2)..).unwrap_or_default();
        if after.starts_with(b">") {
            return Some(at.saturating_add(3));
        }
        if after.starts_with(b"!>") {
            return Some(at.saturating_add(4));
        }
        from = at.saturating_add(1);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use html5ever::interface::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
    use html5ever::tendril::{StrTendril, TendrilSink};
    use html5ever::{local_name, ns, Attribute, LocalName, QualName};
    use proptest::prelude::*;
    use std::borrow::Cow;
    use std::cell::{Ref, RefCell};

    /// #1530: the work is the estimated depth before each tag, summed by
    /// hand here. Since #2162 only at the tags where html5ever may walk the
    /// stack: a `<br>` with no formatting element open walks nothing.
    #[test]
    fn the_work_is_the_depth_summed_over_the_tags() {
        // <div> at 0, <div> at 1, <div> at 2; the two `<br>`s are 0.
        assert_eq!(work("<div><div><div><br><br>"), 3);
        // Then </div> at 3, 2 and 1.
        assert_eq!(work("<div><div><div><br><br></div></div></div>"), 9);
        // Every tag counts once for the tags (#2162).
        assert_eq!(
            work_classes("<div><div><div><br><br></div></div></div>").tags,
            8
        );
        // Text, comments and the tags in a comment, a script or a style add
        // nothing; the `<script>` and `<style>` start tags count, at 1.
        assert_eq!(
            work("<div>a<!--<p><p>--><script><p><p></script><style><b></style>b"),
            2
        );
        // A `</p>` with no `<p>` open closes the `<p>` html5ever inserts:
        // each one at 2 under two `<div>`s.
        assert_eq!(work("<div><div></p></p></p>"), 1 + 3 * 2);
        // A `<b>` popped by `</div>` still counts while it's pending:
        // <div> 0, <b> walks nothing (nothing on the list yet), </div> at
        // 2, then `<i>` at 1 (the pending `<b>`), and 64 for opening the
        // `<b>` again under the `<i>` (#1531).
        assert_eq!(work("<div><b></div><i>"), 3 + 64);
        assert_eq!(work_classes("<div><b></div><i>").copies, 64);
        // The sums saturate instead of overflowing.
        let mut depth = Depth::new(usize::MAX);
        depth.work.walk = usize::MAX - 1;
        depth.work.tags = usize::MAX - 1;
        let _ = depth.scan("<div><div><div>");
        assert_eq!(depth.work.walk, usize::MAX);
        assert_eq!(depth.work.tags, usize::MAX);
    }

    /// #2162: only the tags where html5ever may walk the stack are charged
    /// the depth. A `<br>`, an `<img>`, a `<span>` or a `<b>` with no
    /// formatting element open walk nothing; a `</b>` or `</span>` stops at
    /// the current node when that's special or the element itself. A tag
    /// the scan doesn't know is a walker, and so is every tag once the
    /// model isn't plainly in body: a formatting element open, a table, a
    /// pending copy, SVG.
    #[test]
    fn only_walkers_are_charged_the_depth() {
        let divs = "<div><div><div>";
        // The `<div>`s at 0, 1 and 2: 3 before whatever follows.
        for (tail, walk) in [
            ("<br><img><wbr><span></span><b>", 0),
            ("<BR><Span></SPAN>", 0),
            ("</b></span></i>", 0),
            ("<br/>", 0),
            ("</br>", 0),
            // Unknown, and tags that walk.
            ("<foo>", 3),
            ("<selectedcontent>", 3),
            ("<hr>", 3),
            ("<p/>", 3),
            ("</p>", 3),
            ("<a>", 3),
            ("<nobr>", 3),
            // A `</b>` over a `<span>` walks down to the `<div>`.
            ("<span></b>", 4),
            // With a formatting element open, a reconstruct point walks
            // down to it: `<b>` at 3 is free, the `<br>` at 4 isn't.
            ("<b><br>", 4),
            // In a table, a `<br>` is fostered: html5ever looks for the
            // table on the stack.
            ("<table><br>", 3 + 4),
            // A pending `<b>`: `<p>` at 3, `<b>` free, `</p>` at 5, then
            // the text walks at 4 (3 open, 1 pending), as does the `<br>`.
            ("<p><b></p>x<br>", 3 + 5 + 4 + 4),
            // SVG: everything walks.
            ("<svg><br>", 3 + 4),
            // `<input>` looks for a `select` in scope; with the form
            // pointer set, `<img>` and `<input>` look for a `template`.
            ("<input>", 3),
            ("<img><image>", 0),
            ("<form><img><image>", 3 + 4 + 4),
            ("<FORM><IMG>", 3 + 4),
            // `</form>` clears the pointer.
            ("<form></form><img>", 3 + 4),
            // A raw-text element's end tag walks nothing.
            ("<title></title><textarea></textarea>", 3 + 3),
        ] {
            let html = format!("{divs}{tail}");
            assert_eq!(walk_work(&html), 3 + walk, "{tail}");
        }
    }

    /// #2162 (rule 72): each place that adds work adds it to its own class.
    /// Tags in a CDATA section go to the walk (`count_text_work`), at the
    /// depth there, and to the tags; their attributes to the attribute
    /// pairs (`hedge_markup`); a tag's own attributes too (`read_attrs`);
    /// formatting opened again to the copies (`maybe_reopen_at_top`).
    #[test]
    fn each_charge_goes_to_its_class() {
        let ten: String = (0..10).map(|i| format!(" a{i}")).collect();
        // `<div>` at 0, `<svg>` at 1, then 5 end tags in the CDATA at 2,
        // and its one character token at 2 (#2202 review).
        let cdata = format!("<div><svg><![CDATA[{}]]>", "</p>".repeat(5));
        assert_eq!(
            work_classes(&cdata),
            Work {
                walk: 1 + 5 * 2 + 2,
                copies: 0,
                attr_pairs: 0,
                tags: 2 + 5,
            }
        );
        // 10 attributes in the CDATA: 45 pairs, 5 steps; the tag also
        // counts in `in_text`, so the end tag after it is at 3.
        let hedged = format!("<div><svg><![CDATA[<p{ten}></p>]]>");
        let classes = work_classes(&hedged);
        assert_eq!(classes.attr_pairs, 5);
        assert_eq!(classes.copies, 0);
        assert_eq!(attr_pair_work(&format!("<p{ten}>x")), 5);
        assert_eq!(walk_work(&format!("<p{ten}>x")), 0);
        // A `<form` in such text may set html5ever's form pointer that the
        // scan doesn't see; the `<img>` after it walks all the same.
        let cdata_form = "<div><svg><![CDATA[<form>]]></svg><img>";
        let before_img = walk_work("<div><svg><![CDATA[<form>]]></svg>");
        assert!(walk_work(cdata_form) > before_img);
        // A raw-text element's end tag is a tag too.
        assert_eq!(work_classes("<title></title>").tags, 2);
        // In a cell, as in body, a `<br>` or a `<span>` walks nothing.
        let cell = "<table><tr><td>";
        assert_eq!(
            walk_work(&format!("{cell}<br><span></span>")),
            walk_work(cell)
        );
        let reopened = work_classes("<p><b x=1><i></p>x");
        assert_eq!((reopened.copies, reopened.attr_pairs), (192, 0));
    }

    /// #1530: over the work budget the scan stops; under it, it doesn't,
    /// however deep (within the depth limit) or flat the input is.
    #[test]
    fn the_work_budget_stops_the_scan() {
        let deep = "<div>".repeat(1000);
        let tags = "</p>".repeat(5_000);
        // About 1,000 levels times 5,000 tags.
        assert!(!too_deep_or_costly(
            &format!("{deep}{tags}"),
            1024,
            6_000_000
        ));
        assert!(too_deep_or_costly(
            &format!("{deep}{tags}"),
            1024,
            4_000_000
        ));
        // Near the depth limit with almost no tags after it: the budget
        // doesn't decide.
        assert!(!too_deep_or_costly(&"<div>".repeat(1022), 1024, 1_000_000));
        // Flat: a million `<br>`s at depth 0 are no work at all.
        assert_eq!(work(&"<br>".repeat(1_000_000)), 0);
    }

    /// #1530 self-review: text the scan skips but html5ever may read as
    /// markup, a `<style>` html5ever keeps in MathML or a CDATA section, is
    /// charged for its tags too, end tags included, at the depth there.
    #[test]
    fn skipped_foreign_text_is_charged_its_tags() {
        // `<style>` under an `annotation-xml` whose encoding isn't HTML:
        // markup to html5ever, and to the scan since #1336.
        let style = format!(
            "{}<math><annotation-xml encoding=\"&amp;\"><style>{}",
            "<div>".repeat(1000),
            "</p>".repeat(1_000_000)
        );
        assert!(!too_deep(&style, 1024), "the depth alone doesn't decide");
        assert!(too_deep_or_costly(&style, 1024, 30_000_000));
        let cdata = format!(
            "{}<svg><![CDATA[{}]]>",
            "<div>".repeat(1000),
            "</p>".repeat(1_000_000)
        );
        assert!(!too_deep(&cdata, 1024));
        assert!(too_deep_or_costly(&cdata, 1024, 30_000_000));
        // Hand-computed (#1336: the scan decodes the `encoding` now, and
        // `&` isn't HTML, so the `<style>` is a MathML element as it is to
        // html5ever): 0 at `<math>`, 1 at `<annotation-xml>`, 2 at
        // `<style>`, 3 at `<b>`, which breaks out to the top, and 1 at
        // `</b>`.
        assert_eq!(
            work("<math><annotation-xml encoding=\"&amp;\"><style><b></b>"),
            1 + 2 + 3 + 1
        );
        assert_eq!(markup_in("a<b>c</d> < </ <1 </e"), 3);
    }

    /// #1530: every fixture that isn't meant to be deep stays far under the
    /// sanitiser's work budget, a hundred times over, and so does a large
    /// newsletter made of the layout fixtures repeated to about 1 MB.
    #[test]
    fn the_fixtures_stay_far_under_the_work_budget() {
        let root = format!("{}/../../../tests/fixtures", env!("CARGO_MANIFEST_DIR"));
        let mut bodies = Vec::new();
        for dir in ["html", "html/trackers", "mime"] {
            let Ok(entries) = std::fs::read_dir(format!("{root}/{dir}")) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let name = path.display().to_string();
                let Ok(bytes) = std::fs::read(&path) else {
                    continue;
                };
                let html = if name.ends_with(".eml") {
                    crate::parse_message(&bytes)
                        .ok()
                        .and_then(|m| m.text_html)
                        .map(crate::UnsanitisedHtml::into_unsanitised_string)
                } else if name.ends_with(".html") {
                    String::from_utf8(bytes).ok()
                } else {
                    None
                };
                if let Some(html) = html {
                    bodies.push((name, html));
                }
            }
        }
        assert!(bodies.len() > 50, "only {} fixtures", bodies.len());
        let layout: String = bodies
            .iter()
            .filter(|(name, _)| name.contains("layout-"))
            .map(|(_, html)| html.as_str())
            .collect();
        assert!(!layout.is_empty());
        let big = layout.repeat((1 << 20) / layout.len() + 1);
        bodies.push(("layout fixtures to 1 MB".to_owned(), big));
        let budget = super::super::MAX_NESTING_WORK;
        let escape_budget = super::super::MAX_CHAR_REF_WORK;
        let attrs_cap = super::super::MAX_ATTRS_PER_TAG;
        for (name, html) in &bodies {
            let (work, escapes, attrs) = (work(html), escape_work(html), most_attrs(html));
            if name.contains("costly-") {
                // Costly on purpose: clearly over a budget, so the fallback
                // test still tests it if it's tuned.
                assert!(
                    work > budget * 2 || escapes > escape_budget * 2 || attrs > attrs_cap * 2,
                    "{name}: {work}, {escapes}, {attrs}"
                );
                continue;
            }
            // Real mail has a few attributes a tag, and short text nodes.
            assert!(attrs < attrs_cap / 50, "{name}: {attrs} attributes");
            assert!(escapes < escape_budget / 100, "{name}: {escapes}");
            if too_deep(html, super::super::MAX_NESTING) {
                // Deep on purpose (deep-*.html and the like).
                continue;
            }
            assert!(work < budget / 100, "{name}: {work}");
        }
    }

    /// The HTML bodies of the fixtures, and the layout fixtures repeated to
    /// about 1 MB, as [`the_fixtures_stay_far_under_the_work_budget`] reads
    /// them.
    fn fixture_bodies() -> Vec<(String, String)> {
        let root = format!("{}/../../../tests/fixtures", env!("CARGO_MANIFEST_DIR"));
        let mut bodies = Vec::new();
        for dir in ["html", "html/trackers", "mime"] {
            let Ok(entries) = std::fs::read_dir(format!("{root}/{dir}")) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let name = path.display().to_string();
                let Ok(bytes) = std::fs::read(&path) else {
                    continue;
                };
                let html = if name.ends_with(".eml") {
                    crate::parse_message(&bytes)
                        .ok()
                        .and_then(|m| m.text_html)
                        .map(crate::UnsanitisedHtml::into_unsanitised_string)
                } else if name.ends_with(".html") {
                    String::from_utf8(bytes).ok()
                } else {
                    None
                };
                if let Some(html) = html {
                    bodies.push((name, html));
                }
            }
        }
        let layout: String = bodies
            .iter()
            .filter(|(name, _)| name.contains("layout-"))
            .map(|(_, html)| html.as_str())
            .collect();
        assert!(!layout.is_empty());
        let big = layout.repeat((1 << 20) / layout.len() + 1);
        bodies.push(("layout fixtures to 1 MB".to_owned(), big));
        bodies
    }

    /// #2162: each class of the work on its own stays at least ten times
    /// under its cap on every fixture that isn't deep or costly on
    /// purpose, the layout fixtures repeated to 1 MB included.
    #[test]
    fn the_fixtures_stay_far_under_each_work_cap() {
        let caps = super::super::LIMITS.budget.work;
        let mut most = Work::default();
        let bodies = fixture_bodies();
        assert!(bodies.len() > 50, "only {} fixtures", bodies.len());
        for (name, html) in &bodies {
            if name.contains("costly-") || too_deep(html, super::super::MAX_NESTING) {
                continue;
            }
            let work = work_classes(html);
            for (class, count, cap) in [
                ("walk", work.walk, caps.walk),
                ("copies", work.copies, caps.copies),
                ("attribute pairs", work.attr_pairs, caps.attr_pairs),
                ("tags", work.tags, caps.tags),
            ] {
                assert!(count.saturating_mul(10) <= cap, "{name}: {class} {count}");
            }
            most.walk = most.walk.max(work.walk);
            most.copies = most.copies.max(work.copies);
            most.attr_pairs = most.attr_pairs.max(work.attr_pairs);
            most.tags = most.tags.max(work.tags);
        }
        println!("the most of each class on a fixture: {most:?}");
    }

    /// #1533: attributes are name tokens, quoted or not, with or without a
    /// value, duplicates too; text in values, scripts, styles and comments
    /// isn't counted.
    #[test]
    fn attributes_are_counted_per_tag() {
        assert_eq!(most_attrs("<p a b='c d e' f=g/ h i=\"j k\" a>x</p>"), 6);
        assert_eq!(most_attrs("<p/a/b/c>"), 3);
        assert_eq!(most_attrs("<p title=\"a b c d e f\">x</p>"), 1);
        assert_eq!(
            most_attrs("<p>x<script>var s = '<p a b c d>';</script></p>"),
            0
        );
        assert_eq!(most_attrs("<style>p a b c d { }</style><p>x</p>"), 0);
        assert_eq!(most_attrs("<!-- <p a b c d> --><p>x</p>"), 0);
        assert_eq!(most_attrs("<p a b>x</p c d e>"), 3);
        // Cut off by the end of the input: dropped, as html5ever drops it.
        assert_eq!(most_attrs("<p a>x<p a b c d"), 1);
        // A raw text element's closer is read with its attributes.
        assert_eq!(most_attrs("<textarea>x</textarea a b c d>"), 4);
    }

    /// #1533: a tag with the cap's attributes passes, one more doesn't.
    #[test]
    fn the_attribute_cap_is_inclusive() {
        let budget = |attrs_per_tag| Budget {
            depth: usize::MAX,
            work: Work::UNLIMITED,
            attrs_per_tag,
            escapes: u64::MAX,
        };
        assert!(!over_budget("<p a b c>x</p>", &budget(3)));
        assert!(over_budget("<p a b c d>x</p>", &budget(3)));
        assert!(over_budget("<p>x</p a b c d>", &budget(3)));
    }

    /// #1533: a tag with many attributes is charged for comparing them, so
    /// many tags just under the cap add up. Ten attributes are 45 pairs, 5
    /// steps at 8 pairs a step; `<p>` itself is at depth 0. Three
    /// attributes are 3 pairs: no step.
    #[test]
    fn attribute_pairs_are_charged_to_the_work() {
        let ten: String = (0..10).map(|i| format!(" a{i}")).collect();
        assert_eq!(work(&format!("<p{ten}>x")), 5);
        assert_eq!(work("<p a b c>x"), 0);
    }

    /// #1531: the formatting elements opened again at a reconstruct point
    /// are charged, one copy for each and one for each attribute, at
    /// [`STEPS_PER_COPY`] a copy.
    ///
    /// `<p>` at depth 0, `<b x=1>` walks nothing (nothing on the list yet,
    /// #2162), `<i>` at 2, `</p>` at 3: 5. `</p>` pops `<i>` and `<b>`,
    /// which stay on the list, so the text after it opens both again:
    /// `<b x=1>` is 2 copies (itself and `x`), `<i>` 1, so 3 x 64 = 192
    /// more, and the text walks at 2 (the two pending, #2162): 199 in all.
    /// A second text right after opens nothing again, but walks at 2 too.
    /// A `<p>` doesn't open them, the text in it does: 5, `<p>` at 2, the
    /// text at 3, 192, then `</p>` at 3.
    #[test]
    fn reopened_formatting_elements_are_charged() {
        assert_eq!(work("<p><b x=1><i></p>"), 5);
        assert_eq!(work("<p><b x=1><i></p>x"), 5 + 2 + 192);
        assert_eq!(work_classes("<p><b x=1><i></p>x").copies, 192);
        assert_eq!(work("<p><b x=1><i></p>x<!---->y"), 5 + 2 + 192 + 2);
        assert_eq!(work("<p><b x=1><i></p><p>x</p>"), 5 + 2 + 3 + 192 + 3);
    }

    /// #1531: formatting closed out of order: `<b>` at 0, `<i>` at 1,
    /// `</b>` at 2. The adoption agency pops `<i>` with `<b>`, and `<i>`
    /// stays on the list; `</i>` at 1 (the pending `<i>`) takes it off.
    /// Nothing is pending at the text, and nothing went negative.
    #[test]
    fn formatting_closed_out_of_order_is_not_charged() {
        assert_eq!(work("<b><i></b></i>x"), 4);
        assert_eq!(work("<b><i></b></i>x</i></b></i>y"), 4);
    }

    /// #1534: the escape work is each text node's `&`s and `0xC2` bytes
    /// times its length, worked out by hand below.
    #[test]
    fn escape_work_is_per_text_node() {
        // "a&amp;b&amp;": 2 escapes, 12 bytes.
        assert_eq!(escape_work("<p>a&amp;b&amp;</p>"), 24);
        // A `<br>` ends the text node: 2 x 10, then 1 x 5.
        assert_eq!(escape_work("<p>&amp;&amp;<br>&amp;</p>"), 25);
        // Without it, one node: 3 x 15.
        assert_eq!(escape_work("<p>&amp;&amp;&amp;</p>"), 45);
        // So does a comment, and an element.
        assert_eq!(escape_work("<p>&amp;&amp;<!---->&amp;</p>"), 25);
        assert_eq!(escape_work("<p>&amp;&amp;<i>&amp;</i></p>"), 25);
        // A literal U+00A0 (0xC2 0xA0) is one: 1 x 3 ("a" and two bytes).
        assert_eq!(escape_work("<p>a\u{a0}</p>"), 3);
        // A bare `&`: 1 x 2.
        assert_eq!(escape_work("<p>& </p>"), 2);
        // A start tag's attribute value is its own run: 2 x 10; an end
        // tag's attributes are dropped.
        assert_eq!(
            escape_work("<a title=\"&amp;&amp;\">x</a title=\"&amp;\">"),
            20
        );
        // Text fostered in front of a table goes on one node however much
        // of the table is between: 2 x 10.
        assert_eq!(
            escape_work("<table>&amp;<tr><td>x</td></tr>&amp;</table>"),
            20
        );
        // A script's content is dropped with it; a textarea's stays.
        assert_eq!(escape_work("<script>a && b && c</script>"), 0);
        assert_eq!(escape_work("<textarea>&amp;&amp;</textarea>"), 20);
    }

    /// #1534: many short text nodes with a few references each are linear
    /// work, one long one isn't: 4 times the input is 4 times the work, or
    /// 16 times.
    #[test]
    fn escape_work_grows_with_the_longest_text_node() {
        let short = |n: usize| escape_work(&"<p>a&amp;b</p>".repeat(n));
        assert_eq!(short(4_000), 4 * short(1_000));
        let long = |n: usize| escape_work(&format!("<p>{}</p>", "&amp;".repeat(n)));
        assert_eq!(long(4_000), 16 * long(1_000));
    }

    /// #1534: an escape budget is checked at the end too, for text after
    /// the last tag.
    #[test]
    fn the_escape_budget_counts_text_after_the_last_tag() {
        let budget = |escapes| Budget {
            depth: usize::MAX,
            work: Work::UNLIMITED,
            attrs_per_tag: usize::MAX,
            escapes,
        };
        assert!(!over_budget("<p>&amp;&amp;&amp;", &budget(45)));
        assert!(over_budget("<p>&amp;&amp;&amp;", &budget(44)));
    }

    /// #1531 self-review: the same formatting tag left open in every
    /// paragraph is charged at most [`NOAHS_ARK`] times a reconstruct, as
    /// html5ever keeps at most three of them on the list, so the work stays
    /// linear. Different attributes are different elements, all charged.
    #[test]
    fn identical_pending_elements_are_charged_three_times() {
        let font = |n: usize| work(&"<p><font face=\"Arial\">Text</p>".repeat(n));
        assert!(font(200) < 3 * font(100), "{} {}", font(100), font(200));
        assert!(
            font(700) < super::super::MAX_NESTING_WORK / 10,
            "{}",
            font(700)
        );
        let b = |n: usize| work(&"<p><b>x</p>".repeat(n));
        assert!(b(1000) < super::super::MAX_NESTING_WORK / 10, "{}", b(1000));
        // The attributes in any order are the same element.
        let swapped = |n: usize| {
            work(&"<p><font face=a color=b>x</p><p><font color=b face=a>x</p>".repeat(n))
        };
        assert!(swapped(200) < 3 * swapped(100));
        // Different values: each one pending is charged at each paragraph.
        let distinct = |n: usize| {
            let opened: String = (0..n).map(|i| format!("<b x={i}>")).collect();
            work(&format!("<p>{opened}</p>{}", "<p>x</p>".repeat(n)))
        };
        assert!(distinct(200) > 3 * distinct(100));
    }

    /// #1533, #1534 self-review: in text the scan skips but html5ever may
    /// read as markup, the tags' attributes count, and the text counts for
    /// the escape work even in an element ammonia drops with its content.
    #[test]
    fn text_html5ever_may_read_as_markup_is_charged() {
        // An encoding that isn't HTML: the style is a MathML element
        // (#1336: with `text/html` it's an integration point, where the
        // style's text is raw text for sure).
        let open = "<math><annotation-xml encoding=\"&amp;\"><style>";
        assert_eq!(most_attrs(&format!("{open}<p a b c d e>x</style>")), 5);
        assert_eq!(most_attrs("<svg><![CDATA[<p a b c d>]]></svg>"), 4);
        // The `&amp;` in the encoding costs its own escape work.
        let attribute = escape_work(&format!("{open}</style>"));
        assert_eq!(escape_work(&format!("{open}&&&&</style>")), attribute + 16);
        // Without SVG or MathML open, or under an integration point, the
        // style's text is gone.
        assert_eq!(most_attrs("<style><p a b c d e>x</style>"), 0);
        assert_eq!(escape_work("<style>&&&&</style>"), 0);
        let sure = "<math><annotation-xml encoding=\"text/html\"><style>";
        // Only the `encoding` counts there.
        let bare = format!("{sure}</style>");
        assert_eq!(
            most_attrs(&format!("{sure}<p a b c d e>x</style>")),
            most_attrs(&bare)
        );
        assert_eq!(
            escape_work(&format!("{sure}&&&&</style>")),
            escape_work(&bare)
        );
    }

    /// #1534 self-review: the text fostered in front of one table doesn't
    /// join the text in front of the next.
    #[test]
    fn fostered_text_ends_with_its_table() {
        let table = "<table>&nbsp;<tr><td>x</td></tr></table>";
        let one = escape_work(table);
        assert!(one > 0);
        assert_eq!(escape_work(&table.repeat(1000)), 1000 * one);
    }

    /// #1534 self-review: a NUL counts 3 bytes, the U+FFFD html5ever puts
    /// in its place in an attribute value.
    #[test]
    fn a_nul_counts_three_bytes() {
        assert_eq!(escape_work("<p title=\"&\0\0\0\">x</p>"), 10);
        assert_eq!(escape_work("<p title=\"&abc\">x</p>"), 4);
    }

    /// #1538 review: a formatting element opened again is charged its
    /// attribute bytes too, one more copy for each [`BYTES_PER_COPY`]:
    /// `title=""` is 5 bytes, under one; with 640 more it is 10 more, at
    /// [`STEPS_PER_COPY`] each. Its value's escape work is charged again
    /// for each copy: 20 at the tag, 20 for the copy the text opens.
    #[test]
    fn reopened_attribute_bytes_are_charged() {
        let small = work("<p><b title=\"\"></p>x");
        let big = work(&format!("<p><b title=\"{}\"></p>x", "a".repeat(640)));
        assert_eq!(big, small + 10 * STEPS_PER_COPY);
        assert_eq!(escape_work("<p><b title=\"&amp;&amp;\"></p>"), 20);
        assert_eq!(escape_work("<p><b title=\"&amp;&amp;\"></p>x"), 40);
    }

    /// #1538 review: a table nested in a cell doesn't end the text
    /// fostered in front of the outer table: 10 runs of 10 `&amp;`, one
    /// node of 100 escapes and 500 bytes. The text in front of a table is
    /// the node its fostered text joins: 3 escapes, 15 bytes.
    #[test]
    fn fostered_text_survives_nested_tables() {
        let part = format!("{}<tr><td><table></table></td></tr>", "&amp;".repeat(10));
        let html = format!("<table>{}</table>", part.repeat(10));
        assert_eq!(escape_work(&html), 100 * 500);
        assert_eq!(escape_work("<div>&amp;&amp;<table>&amp;</table></div>"), 45);
    }

    /// #1273 round 2: the end of a comment is found in one forward pass;
    /// both endings, the earlier one winning, and runs of dashes.
    #[test]
    fn comment_ends_are_found_in_one_pass() {
        assert_eq!(comment_end("x-->"), Some(4));
        assert_eq!(comment_end("x--!>"), Some(5));
        assert_eq!(comment_end("a--!>b-->"), Some(5));
        assert_eq!(comment_end("a-->b--!>"), Some(4));
        assert_eq!(comment_end("a---->"), Some(6));
        assert_eq!(comment_end("a--!-->"), Some(7));
        assert_eq!(comment_end("a-- >"), None);
        assert_eq!(comment_end("a--"), None);
        assert_eq!(comment_end(""), None);
    }

    /// #1273 round 2: 1 MiB of short comments, none ending in `--!>`, used
    /// to search to the end of the input for each one.
    #[test]
    fn many_short_comments_scan_quickly() {
        let html = repeat("<!--x-->", 128 * 1024);
        let started = std::time::Instant::now();
        assert!(!too_deep(&html, 1024));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }

    /// #1296 round 2 review: with 8 specials above an `<a>`, a second `<a>`
    /// runs the adoption agency, which stops with a clone of the first above
    /// the 8th special. html5ever takes only the original off, so the clone
    /// stays on the list and opens again after each closer, piling up.
    #[test]
    fn a_misnested_a_under_8_specials_keeps_its_clone() {
        let cycle =
            |k: usize| format!("<a id={k}>{}<a>{}", repeat("<div>", 8), repeat("</div>", 8));
        for (inner, outer) in [(4, 3), (10, 10)] {
            let html: String = (0..outer)
                .map(|m| {
                    let cycles: String = (0..inner).map(|k| cycle(m * inner + k)).collect();
                    format!("x<div>{cycles}</div>")
                })
                .collect();
            assert!(
                estimate(&html) >= oracle(&html),
                "{inner}, {outer}: {} < {}",
                estimate(&html),
                oracle(&html)
            );
        }
    }

    /// #1273 round 2 (proptest): the adoption agency pops an `<i>` that
    /// html5ever opened again, and the `<mi>` above it; a later `</mi>` must
    /// not close the model's stale copy and the `<math>` above it.
    #[test]
    fn an_element_the_adoption_agency_removed_closes_nothing() {
        let html = format!(
            "<div><h1><i class=x></h1><mi></i><b><math><mi><span></mi>{}",
            repeat("<div>", 4)
        );
        assert!(estimate(&html) >= oracle(&html), "{}", estimate(&html));
    }

    /// #1273 round 2: the same with a furthest block above the `<i>`: a
    /// later `</span>` must not leave the estimate short either.
    #[test]
    fn an_element_removed_under_a_furthest_block_closes_nothing() {
        let html = format!(
            "<i><span><div></i></div>{}</span>{}",
            repeat("<label>", 5),
            repeat("<div>", 4)
        );
        assert!(
            estimate(&html) >= oracle(&html),
            "{} < {}",
            estimate(&html),
            oracle(&html)
        );
    }

    /// #1273 round 2: a stray `</p>` at the limit makes html5ever insert a
    /// `<p>` one level deeper, and that counts.
    #[test]
    fn a_stray_end_p_at_the_limit_counts() {
        let html = format!("{}</p>", repeat("<div>", 9));
        assert_eq!(estimate(&html), 10);
        assert!(!too_deep(&repeat("<div>", 9), 10));
        assert!(too_deep(&html, 10));
    }

    fn repeat(case: &str, n: usize) -> String {
        case.repeat(n)
    }

    /// #1273 round 1: elements the first version skipped stay open, as in
    /// html5ever: a `</span>` doesn't close past a special `<li>` or `<dd>`,
    /// and `<li>` and `<dd>` don't close each other.
    #[test]
    fn list_items_and_cells_count() {
        assert_eq!(
            estimate(&repeat("<span><li></span><span><dd></span>", 10)),
            40
        );
        assert_eq!(estimate(&repeat("<li><dd>", 10)), 20);
        // table, tbody, tr, td each time.
        assert_eq!(estimate(&repeat("<table><td>", 10)), 40);
        assert!(too_deep(
            &repeat("<span><li></span><span><dd></span>", 5_000),
            1024
        ));
        assert!(too_deep(&repeat("<li><dd>", 5_000), 1024));
        assert!(too_deep(&repeat("<table><td>", 300), 1024));
        // Siblings close each other.
        assert_eq!(estimate(&repeat("<li>a", 5_000)), 1);
        assert_eq!(
            estimate(&format!("<ul>{}</ul>", repeat("<li>a<p>b", 5_000))),
            3
        );
        assert_eq!(
            estimate(&format!("<select>{}</select>", repeat("<option>a", 5_000))),
            2
        );
    }

    /// #1273 round 1: closed markup keeps a small estimate, however often it
    /// repeats.
    #[test]
    fn closed_markup_stays_shallow() {
        for (case, depth) in [
            // A comment in a script doesn't run it to the end.
            ("<div><script><!--x--></script></div>", 2),
            // Scope closers close past table parts.
            ("<div><table><tbody><tr><td>x</td></tr></table></div>", 5),
            ("<div><table><tr><td>x</table></div>", 5),
            // `</form>` closes the form.
            ("<div><form><input></form></div>", 2),
            // `</div>` stops at the table, but the next `<table>` closes
            // it and the `<div>` foster parented above it.
            ("<div><table></div>", 3),
            ("<p>a<div>b</div>", 1),
            ("<h1>a<h2>b</h2>", 1),
            ("<b>a</b><i>b</i>", 1),
            ("<svg><g><desc><span>x</span></desc></g></svg>", 4),
            ("<math><mi><b>x</b></mi></math>", 3),
            ("<template><tr><td>x</td></tr></template>", 3),
            ("<select><optgroup><option>a</select>", 3),
            ("<ruby>a<rt>b<rp>c</ruby>", 2),
        ] {
            let html = repeat(case, 1_000);
            assert_eq!(estimate(&html), depth, "{case}");
            assert!(oracle(&html) <= depth, "{case}");
        }
    }

    /// Steps where html5ever is briefly or quietly deeper than the stack
    /// the model keeps (#1296, found by the property test below).
    #[test]
    fn hidden_levels_count() {
        for (case, real) in [
            // The form goes in and out of the table at once.
            ("<table><form>", 2),
            // `<input>` closes the select and opens the `<b>` again under
            // the `<h1>`, so the next `<h1>` goes inside the `<b>`.
            ("<h1><select><b id=1><input><h1><p>", 4),
            ("<h1><select><b><input><h1><p>", 4),
            // The same through a `<br>`, and through text.
            ("<h1><select><b></select><br><h1><p>", 4),
            ("<h1><select><b></select>x<h1><p>", 4),
        ] {
            assert_eq!(oracle(case), real, "{case}");
            assert!(estimate(case) >= real, "{case}: {}", estimate(case));
        }
    }

    /// `</form>` takes only the form off the stack: a `<b>` opened again
    /// inside it, by an `<optgroup>`, an `<option>` or text, stays open as
    /// its child, so each repeat adds two levels (review of #1354).
    #[test]
    fn formatting_opened_again_inside_a_form_counts() {
        for (case, real) in [
            ("<div><b></div><form><optgroup></form>", 101),
            ("<div><b></div><form><option></form>", 101),
            ("<div><b></div><form>x</form>", 100),
            ("<div><b></div><form><span></form></span>", 101),
        ] {
            let html = repeat(case, 50);
            assert_eq!(oracle(&html), real, "{case}");
            assert!(estimate(&html) >= real, "{case}: {}", estimate(&html));
        }
    }

    /// The `<a>` start tag takes the old `a` out of the middle of the stack
    /// even when the adoption agency stops at a `<select>`, and what it
    /// holds stays open (#1359). `<nobr>` has no such step: a control.
    #[test]
    fn a_adopted_under_a_select_counts() {
        for (case, real) in [
            ("<select></a><a><span>", 31),
            ("</a><a><option><select>", 33),
            ("<a><optgroup><select></a>", 33),
            ("<a><table><td></a><a>", 151),
            ("<select></nobr><nobr><span>", 5),
        ] {
            let html = repeat(case, 30);
            assert_eq!(oracle(&html), real, "{case}");
            assert!(estimate(&html) >= real, "{case}: {}", estimate(&html));
        }
    }

    /// Cases a sweep of repeated snippets found estimating low, each for a
    /// step the model follows now: a link's copy taken out of the middle
    /// of the stack, a link left open under a `<select>`, copies opened
    /// again at several places, formatting elements an adoption popped
    /// staying on the list, and a link closed past a block in it, which
    /// html5ever's further rounds take off the list (#1359).
    #[test]
    fn adoption_leftovers_count() {
        for case in [
            "<select></a><a><form><br></form><h1>a<h2>b<p>",
            "<p><font>x</p><select><a>x",
            "<h1><b>x</h1><p>x<h1>a<h2>b",
            "<p><b>x</p><i></b><h1>a<h2>b",
            "<a><p>x</a><xmp></xmp><span>",
            "<a><p>x</a></p><span>",
        ] {
            let html = repeat(case, 300);
            let real = oracle(&html);
            assert!(real > 100, "{case}: {real}");
            assert!(
                estimate(&html) >= real,
                "{case}: {} < {real}",
                estimate(&html)
            );
        }
        // The last round pops what sits above the last special element
        // too, so `</annotation-xml>` finds nothing to close and `<svg>`
        // stays open around `<xmp>` (a property test seed).
        for case in [
            "<font><li><annotation-xml encoding=\"text/html\"></font>x<svg></annotation-xml><xmp><ol><dt><span><div>",
            "<b><li><span></b><svg></span><xmp><div>",
        ] {
            for n in [1, 30] {
                let html = repeat(case, n);
                let real = oracle(&html);
                assert!(estimate(&html) >= real, "{case} x{n}: {} < {real}", estimate(&html));
            }
        }
    }

    /// `</br>` opens pending formatting elements again, as `<br>` does,
    /// and the newline right after `<pre>` or `<listing>` doesn't: html5ever
    /// drops it, and the text after it is where they open (self-review).
    #[test]
    fn reconstruct_points_after_a_pending_element_count() {
        for case in [
            "<p><b>x</p><h1></br><h2>",
            "<p><b>x</p><pre>\n<h1>a<h2>",
            "<p><b>x</p><pre>\r\n<h1>a<h2>",
            "<p><b>x</p><pre>\r<h1>a<h2>",
            "<p><b>x</p><listing>\n<h1>a<h2>",
            "<p><b>x</p><pre>\n\n<h1>a<h2>",
            "<p><b>x</p><pre><!---->\n<h1>a<h2>",
        ] {
            let html = repeat(case, 30);
            let real = oracle(&html);
            assert!(
                estimate(&html) >= real,
                "{case:?}: {} < {real}",
                estimate(&html)
            );
        }
    }

    /// An `<input>` in a table closes a select open in scope, unless it's
    /// hidden: left open, the select holds the `<math>` html5ever puts under
    /// the table, and `</span>` closes it, so `<textarea>` reads the rest as
    /// text (a property test seed).
    #[test]
    fn an_input_in_a_table_closes_the_select() {
        for case in [
            "<div><table><select><annotation-xml encoding=\"text/html\"><input><math></annotation-xml><textarea><span><td><span>",
            "<table><select><span><input><math></span><textarea><span><td><span>",
            "<table><select><span><input type=hidden><div>",
            "<table><select><span><input type=h&#x69;dden><div>",
            "<table><select><span><input type=hidde><div>",
            "<table><select><span><input type=hidden type=text><div>",
        ] {
            assert!(estimate(case) >= oracle(case), "{case}: {} < {}", estimate(case), oracle(case));
            let html = repeat(case, 30);
            assert!(estimate(&html) >= oracle(&html), "{case} x30: {} < {}", estimate(&html), oracle(&html));
        }
    }

    /// Pending formatting elements opened again under an element stay
    /// under it, so the elements in it still close each other (review of
    /// #1322): 2,000 options in a select stay shallow, also when each
    /// holds a `<br>`, an `<img>` or a closed `<span>` (review of #1354),
    /// and so do 2,000 headings or list items after the paragraph.
    #[test]
    fn formatting_opened_again_underneath_stays_shallow() {
        for (case, depth) in [("<p><font>x</p><select>", 4), ("<p><b>x</p><div>", 4)] {
            for option in [
                "<option>a",
                "<option>a<br>",
                "<option>a<img>",
                "<option><span>a</span>",
            ] {
                let html = format!("{case}{}", repeat(option, 2_000));
                assert!(oracle(&html) <= depth, "{case}{option}: {}", oracle(&html));
                assert!(
                    estimate(&html) <= depth,
                    "{case}{option}: {}",
                    estimate(&html)
                );
            }
        }
        for (item, real) in [("<h1>a", 3), ("<li>a", 2)] {
            let html = format!("<p><font>x</p>{}", repeat(item, 2_000));
            assert_eq!(oracle(&html), real, "{item}");
            assert!(estimate(&html) <= 4, "{item}: {}", estimate(&html));
        }
    }

    /// Forms after the first find the copy of the pending `<b>` already
    /// open, so those `</form>` closes leave nothing behind (#1359 spec).
    #[test]
    fn forms_after_pending_formatting_stay_shallow() {
        for (case, form) in [
            ("<p><b>x</p>", "<form></form>"),
            ("<p><b></p>", "<form>x</form>"),
            ("<p><font>x</p>", "<form><input></form>"),
            ("<p><font>x</p>", "<form>a</form>"),
        ] {
            let html = format!("{case}{}", repeat(form, 2_000));
            assert!(oracle(&html) <= 3, "{case}{form}: {}", oracle(&html));
            assert!(estimate(&html) <= 4, "{case}{form}: {}", estimate(&html));
        }
    }

    /// Raw text holding a tag closes, and its tags don't count (#1296): the
    /// `<div>` and the raw-text element, whatever the repeats.
    #[test]
    fn raw_text_holding_a_tag_closes() {
        for case in [
            "<div><script><!--<script>x</script>--></script></div>",
            "<div><noscript><img src=\"https://t.example/p\"></noscript></div>",
            "<div><textarea><b></textarea></div>",
        ] {
            let html = repeat(case, 100);
            assert_eq!(estimate(&html), 2, "{case}");
            assert!(oracle(&html) <= 3, "{case}");
        }
    }

    /// Inputs where html5ever keeps more open than a simple tag count, which
    /// the estimate must follow.
    #[test]
    fn hidden_nesting_counts() {
        for case in [
            // A breakout leaves SVG; the closer then matches nothing.
            "<svg><span></svg>",
            "<svg><font color=x></svg>",
            // The `<b>` an outer closer pops comes back.
            "<div><b></div>x<div></b>",
            // In a template, a `<tr>` sets the template's mode to rows.
            "<template><div><tr><div>",
            // `</form>` removes only the form.
            "<form><span></form>",
            // Annotation with an HTML encoding reads HTML.
            "<math><annotation-xml encoding=\"text/html\"><div></math>",
        ] {
            assert!(estimate(&repeat(case, 100)) >= 100, "{case}");
        }
    }

    /// #1336: the `encoding` is decoded as html5ever decodes it, so the scan
    /// knows whether an `annotation-xml` is an integration point.
    #[test]
    fn encodings_are_decoded_like_html5ever() {
        for (value, decoded) in [
            ("text&#47;html", &b"text/html"[..]),
            ("text&#x2F;html", b"text/html"),
            ("text&#47html", b"text/html"),
            ("text&sol;html", b"text/html"),
            ("application&sol;xhtml&plus;xml", b"application/xhtml+xml"),
            ("text&solhtml", b"text&solhtml"),
            ("&amp;", b"&amp;"),
            ("&#0;&#233;&#x10FFFF;&#99999999999;", b"\0\0\0\0"),
            ("&#;&#x;", b"&#;&#x;"),
        ] {
            assert_eq!(decode_ascii(value.as_bytes()), decoded, "{value}");
        }
        let html = |encoding: &str| {
            format!(
                "<math><annotation-xml encoding=\"{encoding}\"><style>{}</style>",
                "<div>".repeat(50)
            )
        };
        // #1644 review: the value is compared ignoring ASCII case.
        for encoding in [
            "text&#47;html",
            "text&sol;html",
            "application&sol;xhtml&plus;xml",
            "Text/HTML",
            "TEXT&#47;Html",
            "Application/XHTML+XML",
        ] {
            assert_eq!(oracle(&html(encoding)), 3, "{encoding}");
            assert!(estimate(&html(encoding)) <= 4, "{encoding}");
        }
        for encoding in ["&amp;", "text&solhtml", "text&amp;html"] {
            assert!(oracle(&html(encoding)) >= 50, "{encoding}");
            assert!(estimate(&html(encoding)) >= 50, "{encoding}");
        }
    }

    /// An encoding written with a character reference still names
    /// `text/html` to html5ever, so the `<div>` doesn't break out.
    #[test]
    fn an_encoded_html_encoding_counts() {
        let case = "<math><annotation-xml encoding=\"text&#47;html\"><x><x><x><div>";
        assert!(estimate(&repeat(case, 100)) >= 600);
    }

    /// Popping a marker element doesn't clear the formatting list: after
    /// `</template>` closes the `<object>`, the `<b>` before it is opened
    /// again by the next tag, inside the template still open.
    #[test]
    fn formatting_outlives_an_implicitly_closed_marker() {
        let html: String = (0..200)
            .map(|n| format!("<template><b id={n}><object></template><x>"))
            .collect();
        assert!(estimate(&html) >= 400);
    }

    /// A `<li>` in an SVG `<desc>` closes the `<li>` outside the `<svg>`,
    /// so html5ever is back in HTML and reads `<![CDATA[>` as a bogus
    /// comment: the `<div>`s after it nest.
    #[test]
    fn a_list_item_leaves_svg_before_cdata() {
        let case = format!(
            "<li><svg><desc><li></li><![CDATA[>{}]]>",
            repeat("<div>", 9)
        );
        assert!(estimate(&repeat(&case, 100)) >= 900);
    }

    /// The raw-text elements html5ever opens by the HTML rules, and the
    /// HTML integration points the tests put them under (#1336).
    const RAW_IN_BODY: &[&str] = &[
        "style", "script", "textarea", "title", "xmp", "iframe", "noembed", "noframes", "noscript",
    ];
    const INTEGRATION_POINTS: &[&str] = &[
        "<svg><foreignObject>",
        "<svg><desc>",
        "<svg><title>",
        "<math><mi>",
        "<math><annotation-xml encoding=\"text/html\">",
    ];

    /// #1296: tags in raw text add nothing, whether it ends or runs to the
    /// end of the input. #1336: that holds under an HTML integration point
    /// too, where html5ever reads the text as raw text all the same. (This
    /// test used to want 53 or more under `<svg><desc>`: the over-count.)
    #[test]
    fn tags_in_raw_text_dont_count() {
        for name in RAW_IN_BODY {
            let block = format!("<{name}>{}</{name}>", repeat("<div>", 50));
            assert_eq!(estimate(&repeat(&block, 30)), 1, "{name}");
            let open = format!("<div><{name}>{}", repeat("<div>", 50));
            assert_eq!(estimate(&open), 2, "{name}");
            for point in INTEGRATION_POINTS {
                let closed = format!("{point}<{name}>{}</{name}>", repeat("<div>", 50));
                assert!(estimate(&closed) <= 4, "{closed}: {}", estimate(&closed));
                let open = format!("{point}<{name}>{}", repeat("<div>", 50));
                assert!(estimate(&open) <= 4, "{open}: {}", estimate(&open));
            }
        }
    }

    /// #1336: a breakout tag stops at the `<b>` reopened on top of the
    /// `annotation-xml` (the model keeps the copy out of `open`), but not at
    /// the `annotation-xml` itself: html5ever's loop doesn't check its
    /// `encoding`, for a breakout start tag or a `</br>` alike.
    #[test]
    fn a_breakout_stops_at_a_copy_reopened_on_an_annotation_xml() {
        let html = "<math><annotation-xml encoding=\"text/html\"><h1><b></h1><math><dd><div>";
        assert_eq!(oracle(html), 5);
        assert!(estimate(html) >= 5);
        let html = "<math><annotation-xml encoding=\"text/html\"></br></annotation-xml><template><li><textarea>";
        assert_eq!(oracle(html), 3);
        assert!(estimate(html) >= 3);
    }

    /// #1336: text in a `<mi>` opens the pending `<b>` on top of it, so
    /// html5ever's current node is HTML, and its in-body rules for
    /// `</math>` match no HTML element: nothing closes.
    #[test]
    fn an_end_tag_over_formatting_reopened_in_a_mathml_text_point_closes_nothing() {
        let html =
            "<math><mi><annotation-xml encoding=\"text/html\"><b></annotation-xml>x</math><a><i>";
        assert_eq!(oracle(html), 5);
        assert!(estimate(html) >= 5);
    }

    /// #1336: the `<b>` reopened on top after the `<input>` is HTML, so
    /// html5ever reads `<![CDATA[>` as a bogus comment and opens the
    /// `<math>`: the `<xmp>` is MathML there, and its tags count. Raw text
    /// after any point where the model may have left html5ever's stack
    /// counts, even once nothing on the stack shows it (self-review).
    #[test]
    fn foreign_end_tags_follow_html5evers_scopes() {
        for (html, real) in [
            // html5ever's default scope has no `annotation-xml`: the `</dd>`
            // closes the `<math>`, and what follows is HTML.
            (
                "<dd><math><annotation-xml></dd><template><annotation-xml><img><h2><dt><annotation-xml><noframes>",
                6,
            ),
            // The `<b>` copy under the `<svg>` is HTML: html5ever handles
            // `</math>` with its in-body rules, which ignore it.
            ("<math><mtext><p><b></p><svg></math><a>", 5),
            ("<math><mtext><table><b></table><svg></math><a>", 5),
            (
                "<svg><foreignObject><math><mtext></noframes\t><table><b id=1></table><svg></math><a id=1>",
                7,
            ),
        ] {
            assert_eq!(oracle(html), real, "{html}");
            assert!(estimate(html) >= real, "{html}: {}", estimate(html));
        }
    }

    /// #1336 self-review: the characters of a CDATA section in an
    /// integration point open the pending `<b>` again, under the
    /// `<foreignObject>`, so its end tag doesn't close the copy.
    #[test]
    fn cdata_text_in_an_integration_point_reopens_formatting() {
        let html = "<svg><foreignObject><p><b></p><![CDATA[x]]></foreignObject><p><b></p></br></foreignObject></font><style><div></style>";
        let real = oracle(html);
        assert!(real >= 4, "{real}");
        assert!(estimate(html) >= real, "{} < {real}", estimate(html));
    }

    #[test]
    fn raw_text_after_a_possible_desync_counts() {
        let html = "<svg><foreignObject><select><b><input><![CDATA[><math>]]><xmp><mi>";
        assert_eq!(oracle(html), 6);
        assert!(estimate(html) >= 6);
        let divs = repeat("<div>", 300);
        for html in [
            // A `<!--` in the section opens a real comment that hides the
            // `<style>` start tag from html5ever.
            format!(
                "<svg><foreignObject><select><b><input><![CDATA[><!--]]><style>-->{divs}</style>"
            ),
            format!("<math><mi><select><b><input><![CDATA[><!--]]><style>-->{divs}</style>"),
            // The `</b>` drops the copy, so `</foreignObject>` closes it.
            format!("<svg><foreignObject><p><b></p>x</b></foreignObject><style>{divs}</style>"),
            format!("<svg><desc><p><b></p>x</b></desc><textarea>{divs}</textarea>"),
            format!("<math><mi><p><b></p>x</b></mi><style>{divs}</style>"),
            // A `</b>` reaches the copy and pops the integration point.
            format!(
                "<svg><foreignObject><p><b></p>x<math></b></foreignObject><mtext><xmp>{divs}</xmp>"
            ),
            format!("<math><mi><p><b></p>x<svg></b></mi><desc><style>{divs}</style>"),
            format!("<svg><desc><p><b></p>x<math></b></desc><mtext><style>{divs}</style>"),
            // html5ever's `<mglyph>` is HTML over the copy, so the `<svg>`
            // is SVG and its `<mi>` no integration point.
            format!("<math><mi><p><b></p>x<mglyph><svg><mi><style>{divs}</style>"),
            format!("<math><mi><p><b></p>x<malignmark><svg><mi><xmp>{divs}</xmp>"),
        ] {
            let real = oracle(&html);
            assert!(real >= 300, "{html}: {real}");
            assert!(
                estimate(&html) >= real,
                "{html}: {} < {real}",
                estimate(&html)
            );
        }
    }

    /// #1336: the `<math>` opened over the pending `<b>`'s copy goes with
    /// it at `</b>`, so the `<form>` and `<template>` after it are HTML, and
    /// the `<div>` doesn't break out over them.
    #[test]
    fn an_end_tag_for_a_reopened_copy_closes_the_math_over_it() {
        let html = "<dd><b id=2><dd><math></b><form><template><div><li><b id=1>";
        assert_eq!(oracle(html), 6);
        assert!(estimate(html) >= 6);
        // The `<a>`'s copy is at the bottom, under the divs; the copy
        // reopened under the `<foreignObject>` is the `<nobr>`'s, so the
        // second `<a>` takes the divs as its furthest block, and nothing
        // above them closes.
        let divs = "<div>".repeat(8);
        let html = format!(
            "<select><annotation-xml encoding=\"&amp;\"><a><select>x<p><nobr>{divs}<foreignObject><a><script>"
        );
        assert_eq!(oracle(&html), 13);
        assert!(estimate(&html) >= 13);
    }

    /// `<plaintext>` never closes: everything after it is text, in HTML and
    /// under an HTML integration point alike (#1336).
    #[test]
    fn tags_after_plaintext_dont_count() {
        let tail = repeat("<div>", 50);
        assert_eq!(estimate(&format!("<div><plaintext>{tail}")), 2);
        assert_eq!(
            estimate(&format!("<div><plaintext>{tail}</plaintext>{tail}")),
            2
        );
        let foreign = format!("<svg><desc><plaintext>{tail}");
        assert!(estimate(&foreign) <= 4, "{}", estimate(&foreign));
    }

    /// #1336: the newsletter shape of #1296 wrapped in an unclosed
    /// `<svg><foreignObject>` keeps its HTML.
    #[test]
    fn big_stylesheets_under_an_open_foreign_object_stay_shallow() {
        let style = format!("<style>{}</style>", repeat("a<b{x:y}", 5_000));
        let html = format!(
            "<svg><foreignObject>{}",
            repeat(&format!("{style}<p>text</p>"), 3)
        );
        assert!(!too_deep(&html, 1024), "{}", estimate(&html));
        let html = format!(
            "<svg><foreignObject><div><span>{}",
            repeat(&format!("{style}<p>text</p>"), 3)
        );
        assert!(!too_deep(&html, 1024), "{}", estimate(&html));
    }

    /// #1336: where html5ever may not read the text as raw text, its tags
    /// still count: `style` straight in SVG is an SVG element, a nested
    /// `<svg>` with no integration point is the nearest foreign element, and
    /// an `<mglyph>` keeps a MathML text integration point in MathML.
    #[test]
    fn raw_text_without_a_sure_integration_point_counts() {
        let divs = repeat("<div>", 2_000);
        for case in [
            "<svg><style>",
            "<svg><foreignObject><svg><style>",
            "<svg><foreignObject><svg><g><style>",
            "<math><mi><mglyph><style>",
            "<math><annotation-xml encoding=\"&amp;\"><style>",
            "<math><annotation-xml encoding=\"text&amp;html\"><style>",
            "<math><annotation-xml><style>",
        ] {
            let html = format!("{case}{divs}</style>");
            assert!(too_deep(&html, 1024), "{case}: {}", estimate(&html));
        }
    }

    /// #1336: misnested formatting elements make html5ever's stack differ
    /// from the model's, so raw text after them still counts: above the
    /// integration point, or from below it (the second `<a>` finds no
    /// furthest block, since html5ever's special elements are all HTML, and
    /// takes the `<math>` off the stack with the first).
    #[test]
    fn raw_text_after_an_adoption_in_a_foreign_object_counts() {
        let divs = repeat("<div>", 200);
        for case in [
            "<svg><foreignObject><b><div></b><style>",
            "<svg><foreignObject><i><span><div></i><style>",
            "<svg><foreignObject><a><div><a><style>",
            "<a><math><annotation-xml encoding=\"text/html\"><a><style>",
        ] {
            let html = format!("{case}{divs}</style>");
            let real = oracle(&html);
            assert!(
                estimate(&html) >= real,
                "{case}: {} < {real}",
                estimate(&html)
            );
        }
    }

    /// #1296 self-review: an `encoding` with a character reference that
    /// doesn't decode to `text/html` leaves html5ever in MathML, where
    /// `<style>` isn't raw text and the `<div>`s break out and nest, so the
    /// tags in it must still count (#1336: the scan decodes the `encoding`
    /// and follows MathML there too).
    #[test]
    fn raw_text_the_scan_may_misread_in_foreign_content_counts() {
        let html = format!(
            "<math><annotation-xml encoding=\"&amp;\"><style>{}</style>",
            repeat("<div>", 2_000)
        );
        assert!(too_deep(&html, 1024), "{}", estimate(&html));
    }

    /// #1296 self-review: a cut-off message whose script never closes keeps
    /// its HTML: html5ever reads the rest as text too.
    #[test]
    fn a_script_cut_off_by_the_end_stays_shallow() {
        let html = format!(
            "<div><p>hi</p><script>{}",
            repeat("for(i=0;i<n;i++){}", 2_000)
        );
        assert!(!too_deep(&html, 1024), "{}", estimate(&html));
    }

    /// #1296: a shallow message with a big inline script or stylesheet keeps
    /// its HTML, however many `i<n` and `a<b` it holds.
    #[test]
    fn a_big_closed_script_stays_shallow() {
        let script = format!(
            "<div><script>{}</script></div>",
            repeat("for(i=0;i<n;i++){}", 5_000)
        );
        let style = format!("<style>{}</style>", repeat("a<b{x:y}", 5_000));
        let html = repeat(&format!("{script}{style}<p>text</p>"), 3);
        assert!(!too_deep(&html, 1024), "{}", estimate(&html));
    }

    #[test]
    fn a_text_leaf_counts_toward_the_limit() {
        let html = repeat("<div>", 1024);
        assert!(too_deep(&format!("{html}x"), 1024));
        assert!(!too_deep(&repeat("<div>", 1023), 1024));
    }

    /// Elements whose content html5ever reads as text up to their own
    /// closing tag. The oracle removes them with their content (raw text
    /// serialises unescaped, which it can't read), but html5ever still
    /// decides where that content ends, so a scan that reads past html5ever's
    /// end misses the markup after it and falls below the real depth (#1296).
    const RAW: &[&str] = &[
        "script", "style", "textarea", "title", "xmp", "iframe", "noembed", "noframes", "noscript",
    ];

    /// The tags the property test builds inputs from, and the markers that
    /// end, or don't end, raw text and script data.
    const TOKENS: &[&str] = &[
        "<script>",
        "</script>",
        "</script ",
        "</SCRIPT/",
        "</scripts>",
        "<script ",
        "<Script>",
        "<!--",
        "-->",
        "-",
        ">",
        "<style>",
        "</style>",
        "</style\t",
        "</stylex>",
        "<textarea>",
        "</textarea>",
        "<title>",
        "</TITLE>",
        "<xmp>",
        "</xmp>",
        "<noscript>",
        "</noscript>",
        "<iframe>",
        "</iframe>",
        "<noembed>",
        "</noembed>",
        "<noframes>",
        "</noframes>",
        "</noframes\t",
        "</noframes/",
        "<plaintext>",
        "</",
        "<annotation-xml encoding=\"&amp;\">",
        "<div>",
        "</div>",
        "<span>",
        "</span>",
        "<p>",
        "</p>",
        "<li>",
        "</li>",
        "<dd>",
        "</dd>",
        "<dt>",
        "<b>",
        "</b>",
        "<b id=1>",
        "<i>",
        "</i>",
        "<a>",
        "</a>",
        "<a id=1>",
        "<a id=2>",
        "<a id=3>",
        "<a id=4>",
        "<div><div><div><div><div><div><div><div>",
        "</div></div></div></div></div></div></div></div>",
        "<nobr>",
        "<font color=x>",
        "</font>",
        "<table>",
        "</table>",
        "<tbody>",
        "</tbody>",
        "<tr>",
        "</tr>",
        "<td>",
        "</td>",
        "<th>",
        "<caption>",
        "</caption>",
        "<colgroup>",
        "<col>",
        "<form>",
        "</form>",
        "<select>",
        "</select>",
        "<option>",
        "<optgroup>",
        "<button>",
        "</button>",
        "<h1>",
        "</h1>",
        "<h2>",
        "<ul>",
        "</ul>",
        "<ol>",
        "<pre>",
        "</br>",
        "<pre>\n",
        "<listing>\n",
        "<template>",
        "</template>",
        "<object>",
        "</object>",
        "<applet>",
        "</applet>",
        "<marquee>",
        "<b id=2>",
        "<i class=x>",
        "<svg>",
        "</svg>",
        "<g>",
        "</g>",
        "<desc>",
        "</desc>",
        "<foreignObject>",
        "</foreignObject>",
        "<math>",
        "</math>",
        "<mi>",
        "</mi>",
        "<mo>",
        "</mo>",
        "<mtext>",
        "<mrow>",
        "</mrow>",
        "<annotation-xml encoding=\"text/html\">",
        "<annotation-xml encoding=\"Text/HTML\">",
        "<annotation-xml encoding=\"text&#47;html\">",
        "<annotation-xml encoding=\"text&sol;html\">",
        "<annotation-xml encoding=\"application&sol;xhtml&plus;xml\">",
        "<annotation-xml encoding=\"text&#x2f html\">",
        "<annotation-xml encoding=\"text&#47html\">",
        "<annotation-xml encoding=\"text&solhtml\">",
        "<annotation-xml>",
        "</annotation-xml>",
        "<ruby>",
        "<rt>",
        "<rp>",
        "<img>",
        "<br>",
        "<hr>",
        "<input>",
        "<input type=hidden>",
        "<input type=h&#105;dden>",
        "<g/>",
        "x",
        " ",
        "a<1",
        "<font>",
        "</nobr>",
        "<!--c-->",
        "<![CDATA[>",
        "]]>",
    ];

    /// A tree html5ever builds, kept as parent links: enough to measure how
    /// deep its elements nest, in any namespace (#1336).
    #[derive(Default)]
    struct DepthSink {
        /// Each node's parent, if it has one. Node 0 is the document.
        parents: RefCell<Vec<Option<usize>>>,
        /// Each node's name: a placeholder for nodes that aren't elements.
        names: RefCell<Vec<QualName>>,
        elements: RefCell<Vec<bool>>,
        /// The `annotation-xml` elements html5ever flagged as HTML
        /// integration points.
        annotation_html: RefCell<Vec<usize>>,
        /// Each template element and its contents node.
        templates: RefCell<Vec<(usize, usize)>>,
    }

    impl DepthSink {
        /// A sink holding only the document, as node 0.
        fn with_document() -> Self {
            let sink = Self::default();
            sink.other();
            sink
        }

        fn node(&self, name: QualName, element: bool) -> usize {
            let mut parents = self.parents.borrow_mut();
            parents.push(None);
            self.names.borrow_mut().push(name);
            self.elements.borrow_mut().push(element);
            parents.len() - 1
        }

        fn other(&self) -> usize {
            self.node(QualName::new(None, ns!(), LocalName::from("")), false)
        }

        fn set_parent(&self, child: &NodeOrText<usize>, parent: Option<usize>) {
            if let NodeOrText::AppendNode(child) = child {
                self.parents.borrow_mut()[*child] = parent;
            }
        }
    }

    impl TreeSink for DepthSink {
        type Handle = usize;
        type Output = usize;
        type ElemName<'a> = Ref<'a, QualName>;

        /// The deepest element under the fragment's `html` root.
        fn finish(self) -> usize {
            let parents = self.parents.into_inner();
            let elements = self.elements.into_inner();
            let mut peak = 0;
            for start in 0..parents.len() {
                if !elements[start] {
                    continue;
                }
                let (mut depth, mut at) = (0, Some(start));
                while let Some(node) = at {
                    if node == 0 {
                        // Attached: the element on the document is `html`.
                        peak = peak.max(depth - 1);
                        break;
                    }
                    depth += usize::from(elements[node]);
                    at = parents[node];
                }
            }
            peak
        }

        fn parse_error(&self, _: Cow<'static, str>) {}

        fn get_document(&self) -> usize {
            0
        }

        fn elem_name<'a>(&'a self, target: &'a usize) -> Ref<'a, QualName> {
            Ref::map(self.names.borrow(), |names| &names[*target])
        }

        fn create_element(&self, name: QualName, _: Vec<Attribute>, flags: ElementFlags) -> usize {
            // html5ever never puts anything in an HTML void element, and the
            // scan counts levels that can hold something: a void element is
            // a leaf, like text.
            // WHATWG HTML's void elements, and the obsolete ones html5ever
            // also pops at once.
            let void = name.ns == ns!(html)
                && matches!(
                    &*name.local,
                    "area"
                        | "base"
                        | "basefont"
                        | "bgsound"
                        | "br"
                        | "col"
                        | "embed"
                        | "frame"
                        | "hr"
                        | "img"
                        | "input"
                        | "keygen"
                        | "link"
                        | "meta"
                        | "param"
                        | "source"
                        | "track"
                        | "wbr"
                );
            let node = self.node(name, !void);
            if flags.mathml_annotation_xml_integration_point {
                self.annotation_html.borrow_mut().push(node);
            }
            if flags.template {
                let contents = self.other();
                self.parents.borrow_mut()[contents] = Some(node);
                self.templates.borrow_mut().push((node, contents));
            }
            node
        }

        fn create_comment(&self, _: StrTendril) -> usize {
            self.other()
        }

        fn create_pi(&self, _: StrTendril, _: StrTendril) -> usize {
            self.other()
        }

        fn append(&self, parent: &usize, child: NodeOrText<usize>) {
            self.set_parent(&child, Some(*parent));
        }

        fn append_based_on_parent_node(
            &self,
            element: &usize,
            prev_element: &usize,
            child: NodeOrText<usize>,
        ) {
            let parent = self.parents.borrow()[*element];
            self.set_parent(&child, Some(parent.unwrap_or(*prev_element)));
        }

        fn append_doctype_to_document(&self, _: StrTendril, _: StrTendril, _: StrTendril) {}

        fn get_template_contents(&self, target: &usize) -> usize {
            let templates = self.templates.borrow();
            let found = templates.iter().find(|&&(t, _)| t == *target);
            found.map_or(*target, |&(_, contents)| contents)
        }

        fn same_node(&self, x: &usize, y: &usize) -> bool {
            x == y
        }

        fn set_quirks_mode(&self, _: QuirksMode) {}

        fn append_before_sibling(&self, sibling: &usize, new_node: NodeOrText<usize>) {
            let parent = self.parents.borrow()[*sibling];
            self.set_parent(&new_node, parent);
        }

        fn add_attrs_if_missing(&self, _: &usize, _: Vec<Attribute>) {}

        fn remove_from_parent(&self, target: &usize) {
            self.parents.borrow_mut()[*target] = None;
        }

        fn reparent_children(&self, node: &usize, new_parent: &usize) {
            for parent in self.parents.borrow_mut().iter_mut() {
                if *parent == Some(*node) {
                    *parent = Some(*new_parent);
                }
            }
        }

        fn is_mathml_annotation_xml_integration_point(&self, handle: &usize) -> bool {
            self.annotation_html.borrow().contains(handle)
        }
    }

    /// How deep html5ever's tree for `html` nests, parsed as ammonia parses
    /// it: a fragment in a `<div>`, with ammonia's options (the default
    /// ones, scripting on, so `<noscript>` is raw text; the `false` is only
    /// whether the context element allows scripting). Every element counts,
    /// SVG and MathML ones too, and raw text is a text node (#1336).
    fn oracle(html: &str) -> usize {
        html5ever::parse_fragment(
            DepthSink::with_document(),
            html5ever::ParseOpts::default(),
            QualName::new(None, ns!(html), local_name!("div")),
            vec![],
            false,
        )
        .one(html)
    }

    /// #1645 review: a run of dead forms between the copy and the specials
    /// above it. html5ever's stack still holds more than 8 specials there,
    /// so the adoption stops with a clone that opens again later; past the
    /// bound of specials the model looks at, it can't tell, so the copy
    /// stays pending (and what is above the last special inert).
    #[test]
    fn dead_forms_past_the_bound_keep_the_copy_pending() {
        let divs = "<div>".repeat(8);
        let tail = "<div><span><p><script>".repeat(8);
        for (forms, want) in [(20, 55), (32, 79), (40, 95)] {
            let html = format!(
                "<button><nobr><button>{divs}{}<div></nobr>{tail}",
                "<form><b></form>".repeat(forms)
            );
            let real = oracle(&html);
            assert_eq!(real, want, "{forms} forms");
            assert!(
                estimate(&html) >= real,
                "{forms} forms: estimate {} < {real}",
                estimate(&html)
            );
        }
    }

    /// #1645 self-review: an adoption 8 specials stop. html5ever took the
    /// `<span>` between the `<b>` and the first `<div>` off its stack,
    /// so the `</span>` after it is ignored and each `<sub>` stays open.
    #[test]
    fn an_adoption_stopped_after_8_rounds_leaves_what_it_took_inert() {
        let divs = "<div>".repeat(9);
        let closes = "</div>".repeat(9);
        for (unit, repeats, want) in [
            (
                format!("<p><b></p><span>{divs}</b>{closes}<sub></span>"),
                5,
                18,
            ),
            (
                format!("<p><b></p><span>{divs}</b>{closes}<sub></span>"),
                30,
                68,
            ),
            (format!("<b><span>{divs}</b>{closes}<sub></span>"), 30, 68),
        ] {
            let html = format!("{}{}", unit.repeat(repeats), "<div>".repeat(8));
            let real = oracle(&html);
            assert_eq!(real, want, "{unit} x{repeats}");
            assert!(
                estimate(&html) >= real,
                "{unit} x{repeats}: estimate {} < {real}",
                estimate(&html)
            );
        }
    }

    /// #1645 review: an inert special (one an earlier adoption may have
    /// popped) above the copy, as the scope boundary or the last special.
    /// The model can't tell where html5ever's last special is, so it keeps
    /// the copy pending and what is above inert.
    #[test]
    fn an_inert_special_above_the_copy_never_counts_short() {
        let divs = "<div>".repeat(8);
        let svg = "<svg></script <annotation-xml encoding=\"&amp;\">";
        let after = format!("</nobr><template></i><td><p>{divs}");
        for (before, want) in [
            ("<b><div><p></b>", 13),
            ("<b><table><td></b>", 15),
            ("<b><div><table><td><p></b>", 16),
            ("<a><div></a><b><td><p></b>", 13),
            ("<b><div><b><div></b>", 14),
        ] {
            let html = format!("<button><nobr><button>{before}{svg}{after}");
            let real = oracle(&html);
            assert_eq!(real, want, "{before}");
            assert!(
                estimate(&html) >= real,
                "{before}: estimate {} < {real}",
                estimate(&html)
            );
        }
    }

    /// #1336: the oracle sees nesting inside SVG and MathML, which
    /// ammonia's serialised output hid (it matched `title` as raw text in
    /// any namespace).
    #[test]
    fn the_oracle_sees_foreign_content_nesting() {
        assert!(oracle("<svg><title><div><div><div>") >= 5);
        assert_eq!(oracle(""), 0);
        assert_eq!(oracle("<div><style><div><div></style>"), 2);
    }

    /// #1645: a misnested `<a>` whose copy, reopened under a run of more
    /// than 8 special elements, stops the adoption agency after 8 rounds.
    /// html5ever's clone stays on the list, so after the table both it and
    /// the new `<a>` open again; the scan dropped the clone.
    #[test]
    fn a_clone_left_by_the_eighth_round_stays_pending() {
        let divs = "<div>".repeat(8);
        let html = format!("<table><a id=1><table>x<div>{divs}<a></table>{divs}<span><p><script>");
        let real = oracle(&html);
        assert_eq!(real, 13);
        assert!(
            estimate(&html) >= real,
            "estimate {} < {real}",
            estimate(&html)
        );
    }

    /// #1645: `</nobr>` adopts the copy reopened under a `<button>`: the
    /// first round moves the button out, the second finds no furthest block
    /// and pops the copy's clone with the `<svg>` above it. The `<template>`
    /// after is HTML, under the button, and its cell holds the divs; the
    /// scan kept the `<svg>` open, so the `<p>` broke out of it all.
    #[test]
    fn an_adopted_copy_under_a_special_element_pops_what_is_above_it() {
        let divs = "<div>".repeat(8);
        let html = format!(
            "<button><nobr><button><svg></script <annotation-xml encoding=\"&amp;\"></nobr><template></i><td><p>{divs}"
        );
        let real = oracle(&html);
        assert_eq!(real, 11);
        assert!(
            estimate(&html) >= real,
            "estimate {} < {real}",
            estimate(&html)
        );
    }

    /// #1645 self-review: an adopted copy out of scope behind a table, a
    /// second closer after the copy went off the list, and a `<nobr>` start
    /// tag after a copy opened again (the scan doesn't adopt it there,
    /// #1685): each bounds the real depth.
    #[test]
    fn adopted_copies_under_special_elements_bound_the_depth() {
        let divs = "<div>".repeat(8);
        for case in [
            "<p><b></p>x<table><div></b></table><table><td>",
            "<p><b></p>x<table><div></b><svg><td>",
            "<button><nobr><button></nobr><svg></nobr><template><td><p>",
            "<button><nobr><button><svg></nobr><math></nobr><template><td><p>",
            "<button><nobr><button><math><annotation-xml encoding=\"text/html\"><nobr><template><td><p>",
            "<button><nobr><button><svg><foreignObject><nobr><template><td><p>",
            "<a><button><a><div><svg></a><template><td><p>",
        ] {
            for n in [1, 30] {
                let html = format!("{}{divs}", repeat(case, n));
                let real = oracle(&html);
                assert!(
                    estimate(&html) >= real,
                    "{case} x{n}: {} < {real}",
                    estimate(&html)
                );
            }
        }
    }

    /// #1745: the proptest seed, under a MathML text integration point.
    #[test]
    fn mixed_raw_text_under_mi_bounds_the_depth() {
        let html = "<math><mi></stylex><dt></script></scripts><p><i></noframes\t<Script><div><math><mi></i><style>";
        let real = oracle(html);
        assert!(
            estimate(html) >= real,
            "estimate {} < {real}",
            estimate(html)
        );
    }

    /// #1745: a copy of a pending formatting element, opened again under
    /// `<math>` or `<svg>`, with an integration point above it, is out of
    /// html5ever's default scope, so its end tag is ignored and what follows
    /// nests inside the integration point. The scan popped it all.
    #[test]
    fn an_end_tag_for_a_copy_out_of_scope_closes_nothing() {
        let divs = "<div>".repeat(8);
        for (case, want) in [
            ("<p><i><div><math><mi></i><span>", 5),
            ("<p><i><div><math><mtext></i><span>", 5),
            ("<p><b><div><svg><desc></b><span>", 5),
            ("<p><b><div><svg><foreignObject></b><style>x", 5),
            ("<p><b><div><svg><title></b><b>", 5),
            // The `<a>` start tag runs the same adoption. The scan's `<nobr>`
            // doesn't: it adopts only for a `nobr` in scope in `open` or an
            // inert one on the list, and the copy html5ever opens again under
            // `<mi>` is still pending there (#1685), so
            // this case pins that the plain open it takes instead bounds it.
            ("<p><a><div><math><mi><a><span>", 6),
            ("<p><nobr><div><math><mi><nobr><span>", 6),
        ] {
            assert_eq!(oracle(case), want, "{case}");
            for n in [1, 30] {
                let html = format!("{}{divs}", repeat(case, n));
                let real = oracle(&html);
                assert!(
                    estimate(&html) >= real,
                    "{case} x{n}: {} < {real}",
                    estimate(&html)
                );
            }
        }
    }

    /// #1754, fuzz input 1: `<a>` and `<nobr>` inside a `<select>`, and a
    /// `<select>` inside a `<select>`. The second `<a>` takes the copy of
    /// the first off html5ever's stack, out of scope behind the `<select>`;
    /// that copy still holds the `<nobr>` copy after the `<select>` closes.
    #[test]
    fn a_and_nobr_in_a_select_bound_the_depth() {
        let html = format!(
            "<select><a><nobr><select>x<select><a><nobr><select>x{}",
            "<div>".repeat(8)
        );
        let real = oracle(&html);
        assert!(
            estimate(&html) >= real,
            "estimate {} < {real}",
            estimate(&html)
        );
    }

    /// #1754, fuzz input 2: the `<nobr>` adoption leaves a clone of the
    /// `<i>` on html5ever's stack and list, where the model has the `<i>`
    /// inert. The `</i>` adopts the clone and pops the `<svg>`, so the
    /// `<button>` is HTML and the `</svg>` leaves it open.
    #[test]
    fn an_end_tag_for_a_clone_an_adoption_left_bounds_the_depth() {
        let html = format!(
            "<nobr><i><li><nobr><p><svg></i><button></svg><mi>{}",
            "<div>".repeat(8)
        );
        let real = oracle(&html);
        assert!(
            estimate(&html) >= real,
            "estimate {} < {real}",
            estimate(&html)
        );
    }

    /// #1754: the same with `<a>`, whose start tag adopts the clone too,
    /// and with the clone under fewer and more than 8 special elements.
    #[test]
    fn a_tag_for_a_clone_an_adoption_left_bounds_the_depth() {
        let divs = "<div>".repeat(8);
        for n in [0, 1, 7, 8, 9, 12] {
            let specials = "<li>".repeat(n);
            for (outer, inner) in [("nobr", "i"), ("b", "a"), ("b", "nobr"), ("nobr", "a")] {
                for tail in [
                    format!("</{inner}><button></svg><mi>"),
                    format!("<{inner}><button></svg><mi>"),
                    format!("<span></{inner}><sub>x</span><sup>"),
                ] {
                    let html =
                        format!("<{outer}><{inner}><li>{specials}</{outer}><p><svg>{tail}{divs}");
                    let real = oracle(&html);
                    assert!(
                        estimate(&html) >= real,
                        "{html}: estimate {} < {real}",
                        estimate(&html)
                    );
                }
            }
        }
    }

    /// #1745 review: the copy's place isn't known yet (`not_yet`), so the scan
    /// skips the scope check there. Review found the estimate equal to the real
    /// depth at each count; this pins it. Distinct attributes keep the Noah's
    /// Ark clause from merging the entries.
    #[test]
    fn an_end_tag_for_a_copy_not_yet_placed_bounds_the_depth() {
        for n in [1, 3, 10, 30] {
            let html: String = (0..n)
                .map(|k| {
                    format!("<span><p><i class=k{k}></p><math><mtext><s></mtext><mtext></i></math></span><b>")
                })
                .collect();
            let real = oracle(&html);
            assert!(
                estimate(&html) >= real,
                "x{n}: {} < {real}",
                estimate(&html)
            );
        }
    }

    /// #1806 review: the clone under 8 or more nested specials. html5ever
    /// stops after 8 rounds and keeps what is above the 8th special, so a
    /// later closer finds it there. The model made it all inert, specials
    /// past [`SPECIALS_LOOKED_AT`] too, and a `</div>` then closed a lower
    /// `<div>` (`<li>`s close each other, so they never nested).
    #[test]
    fn an_end_tag_for_a_clone_under_eight_nested_specials_bounds_the_depth() {
        let after = "<div>".repeat(80);
        let mut low = Vec::new();
        for n in [7, 8, 9, 12, 33, 40, 60] {
            let specials = "<div>".repeat(n);
            for (outer, inner) in [("nobr", "i"), ("b", "i"), ("b", "nobr")] {
                for tail in [
                    "</div></div>",
                    "<span></div><span>",
                    "</span></span>",
                    "<span><sub></span></span>",
                ] {
                    let html = format!(
                        "<span><{outer}><{inner}><li>{specials}<span></{outer}></{inner}>{tail}{after}"
                    );
                    let (got, real) = (estimate(&html), oracle(&html));
                    if got < real {
                        low.push(format!("{outer}/{inner} n={n} {tail}: {got} < {real}"));
                    }
                }
            }
        }
        assert!(low.is_empty(), "{low:#?}");
    }

    /// #1806 self-review: the same root cause where the model can't tell how
    /// many specials html5ever holds (dead `<form>`s among them), on the
    /// copy path and in `adopt_inert`. Past [`SPECIALS_LOOKED_AT`] specials,
    /// making only the later ones inert let a `</div>` skip them and close
    /// the 32nd: about 960 against a real depth of 1800.
    #[test]
    fn an_end_tag_under_specials_the_model_cant_count_bounds_the_depth() {
        let middle = format!("{}{}", "<div>".repeat(60), "<form><span></form>".repeat(30));
        let after = "<div>".repeat(120);
        let mut low = Vec::new();
        for (head, end) in [
            ("<p><b></p>x", "</b>"),
            ("<b><i><li></b>", "</i>"),
            ("<b><nobr><li></b>", "<nobr>"),
        ] {
            let html = format!("{head}{middle}<div>{end}</div></div>{after}");
            let (got, real) = (estimate(&html), oracle(&html));
            if got < real {
                low.push(format!("{head} {end}: {got} < {real}"));
            }
        }
        assert!(low.is_empty(), "{low:#?}");
    }

    /// #1806 self-review: after 8 rounds html5ever keeps the clone on the
    /// stack and the list, so a second end tag adopts it again. Leaving the
    /// element pending made that end tag take the `<math>` html5ever keeps
    /// current as popped: 39 against a real depth of 40.
    #[test]
    fn a_second_end_tag_for_a_clone_kept_after_eight_rounds_bounds_the_depth() {
        let html = format!(
            "<b><font color=x><div></b>{}<button><div><math></font><td></font><mi><button><div>",
            "<div>".repeat(31)
        );
        let real = oracle(&html);
        assert!(
            estimate(&html) >= real,
            "estimate {} < {real}",
            estimate(&html)
        );
    }

    /// #1745 self-review: a formatting element gone pending inside the
    /// integration point (`not_yet`) hides where the copy went. The scan took
    /// it off the list and popped its span, while html5ever ignores the end
    /// tag out of scope; that fell one level short per round.
    #[test]
    fn an_end_tag_for_a_copy_hidden_by_a_later_pending_element_bounds_the_depth() {
        let divs = "<div>".repeat(8);
        for case in [
            "<span><p><i class=k></p><math><mtext><p><b></p></i>x",
            "<span><p><i class=k></p><math><mtext><span><b></span></i>x",
        ] {
            for n in [1, 10, 30] {
                let html = format!("{}{divs}", repeat(case, n));
                let real = oracle(&html);
                assert!(
                    estimate(&html) >= real,
                    "{case} x{n}: {} < {real}",
                    estimate(&html)
                );
            }
        }
    }

    /// #1685: html5ever opens a pending `<nobr>` again before a `<nobr>`
    /// start tag adopts it, on top or under fewer and more than 8 special
    /// elements. The model leaves the copy pending and pushes over it.
    #[test]
    fn a_nobr_start_tag_over_a_pending_copy_bounds_the_depth() {
        let divs = "<div>".repeat(8);
        for n in [0, 1, 7, 8, 9, 12] {
            let specials = "<div>".repeat(n);
            for head in ["<p><nobr></p>", "<p><nobr></p>x", "<p><nobr><b></p>x"] {
                for tail in [
                    "<nobr>",
                    "<span><svg><nobr><button></svg><mi>",
                    "<span><nobr></span><sub>",
                ] {
                    let html = format!("{head}{specials}{tail}{divs}");
                    let real = oracle(&html);
                    assert!(
                        estimate(&html) >= real,
                        "{html}: estimate {} < {real}",
                        estimate(&html)
                    );
                }
            }
        }
    }

    /// #1745 review: a scope boundary above the copy that an earlier adoption
    /// left inert may be gone in html5ever, so the scan takes both sides that
    /// err high and returns `Cloned`. Both inputs reach that return (found by
    /// a random search of these tags, 6 million inputs); the estimate equals
    /// the real depth.
    #[test]
    fn an_end_tag_for_a_copy_behind_an_inert_scope_boundary_bounds_the_depth() {
        for html in [
            "<desc><svg><mi></svg></svg><div><a><span></math><mi></i><i><mtext><b><nobr></span></math><a></svg><svg><i><foreignObject></b><a></div><svg><desc><b>x<div><b></div></mi></i></a><b></div></i></div>",
            "<td><svg><div><span>x<i><b><b></svg><a></p><span></span></p><td></div><math><mtext></i></b><foreignObject><div>x<li><foreignObject><b></div><a></i><li><td>x<table><table></mi><td><nobr>",
        ] {
            let real = oracle(html);
            assert!(estimate(html) >= real, "{html}: {} < {real}", estimate(html));
        }
    }

    /// #1745 review: the misnested `<a>` copied under `<math><mi>`, round
    /// after round. Every adoption here returns `Done`; the estimate errs high
    /// (68 against 50 at ten rounds), and #1765 tracks that slack.
    #[test]
    fn an_a_copy_reopened_under_mi_round_after_round_bounds_the_depth() {
        let divs = "<div>".repeat(8);
        for n in [2, 10, 30] {
            let html = format!("{}{divs}", repeat("<p><a><div><math><mi><a><span>", n));
            let real = oracle(&html);
            assert!(
                estimate(&html) >= real,
                "x{n}: {} < {real}",
                estimate(&html)
            );
        }
    }

    /// #1773, item 2: a misnested `<a>` next to a `<select>`, round after
    /// round. On main the estimate was 39 against a real depth of 66 and 67.
    #[test]
    fn a_misnested_a_next_to_a_select_bounds_the_depth() {
        let divs = "<div>".repeat(8);
        for case in [
            "<select><a><i class=q><select>",
            "<span><i class=q></span><select><a><select>",
        ] {
            for n in [1, 10, 30] {
                let html = format!("{}{divs}", repeat(case, n));
                let real = oracle(&html);
                assert!(
                    estimate(&html) >= real,
                    "{case} x{n}: {} < {real}",
                    estimate(&html)
                );
            }
        }
    }

    /// #1754 self-review: inputs where an adoption made a special element
    /// inert that html5ever keeps, or dropped a foreign subtree over a
    /// `<select>`, and the estimate fell under the real depth.
    #[test]
    fn adoptions_keep_special_elements_and_foreign_content_bounded() {
        let mut low = Vec::new();
        for (head, divs) in [
            ("<div><font color=x><i><div></font><li></i></div>", 5),
            ("<div><b><div><font color=x><li></b></font></div>", 5),
            ("<li><b><li><div><nobr><div></b><button></nobr></div>", 4),
            ("<div><a><b><div><a><button></b></div><nobr>", 4),
            ("<div><b><div><p></b></div>", 4),
            ("<div><i><div><li></i></div>", 4),
            (
                "<font color=x><a><div></font><select><svg></a><foreignobject><input>",
                3,
            ),
            ("<select><a><b><div><button><a></b><svg></b><input>", 6),
            (
                "<div><button><font color=x><a><div></font><select><a><input></div><math>",
                6,
            ),
            ("<nobr><b><button><nobr><select><math></b><select><mi>x", 0),
            // A `<nobr>` over an inert entry and a newer pending copy, in
            // an integration point and out of one.
            ("<b><nobr><div></b><p><nobr></p><math><mi><nobr><span>", 8),
            (
                "<b><nobr><div></b><p><nobr></p><svg><foreignObject><nobr><span>",
                8,
            ),
            ("<b><nobr><div></b><p><nobr></p><nobr><span>", 8),
            ("<p><nobr></p><b><nobr><div></b><math><mi><nobr><span>", 8),
        ] {
            let html = format!("{head}{}", "<div>".repeat(divs));
            let (got, real) = (estimate(&html), oracle(&html));
            if got < real {
                low.push(format!("{html}: estimate {got} < {real}"));
            }
        }
        assert!(low.is_empty(), "{low:#?}");
    }

    /// #1813: the adoption agency's inner loop takes a formatting element
    /// off the list once its counter passes 3 (HTML Standard, 13.2.6.4.7,
    /// "adoption agency algorithm", inner loop step 4.4), and then off the
    /// stack (step 4.5). html5ever then ignores an end tag for it, so a
    /// closer for a non-special element above the furthest block closes
    /// that element, not a lower one of the same name. Tested with 3, 4, 8
    /// and 9 formatting elements in each gap and 1, 3, 4, 8 and 9 special
    /// elements (the outer loop's 8 rounds), with an end tag for each of
    /// them.
    #[test]
    fn an_end_tag_for_an_element_the_inner_loop_dropped_bounds_the_depth() {
        const FORMATTING: [&str; 9] = ["i", "u", "s", "em", "strong", "small", "tt", "big", "code"];
        let after = "<div>".repeat(8);
        let mut low = Vec::new();
        for n in [3, 4, 8, 9] {
            let names = FORMATTING.get(..n).unwrap_or_default();
            let gap: String = names.iter().map(|f| format!("<{f}>")).collect();
            for specials in [1, 3, 4, 8, 9] {
                let middle = format!("{gap}<div>").repeat(specials);
                for (name, closed) in names.iter().flat_map(|n| [(n, 0), (n, 1), (n, specials)]) {
                    // Closing the furthest blocks first leaves no special
                    // element between the dropped one and a lower `<span>`.
                    let closers = "</div>".repeat(closed);
                    for tail in [
                        format!("{closers}<span></{name}></span>"),
                        format!("{closers}<span></{name}><sub></span><sup>"),
                        format!("{closers}<span></{name}></{name}></span></span>"),
                    ] {
                        let html = format!("<span><b>{middle}</b>{tail}{after}");
                        let (got, real) = (estimate(&html), oracle(&html));
                        if got < real {
                            low.push(format!("{html}: estimate {got} < {real}"));
                        }
                    }
                }
            }
        }
        assert!(low.is_empty(), "{} low: {low:#?}", low.len());
    }

    /// #1813, the same root cause on the other paths that run the adoption
    /// agency: an `<a>` or `<nobr>` start tag for an element the inner loop
    /// dropped, and an adoption of a copy html5ever opened again (`x` opens
    /// the `<b>` again on top) under the furthest block.
    #[test]
    fn a_tag_for_an_element_the_inner_loop_dropped_bounds_the_depth() {
        let after = "<div>".repeat(8);
        let mut low = Vec::new();
        for gap in [
            "<a><nobr><u><s><em>",
            "<nobr><a><u><s><em>",
            "<a><u><s>",
            "<i><u><s><em>",
        ] {
            for head in ["<span><b>", "<span><p><b></p>x<span>"] {
                for specials in [1, 4, 8, 9] {
                    let middle = format!("{gap}<div>").repeat(specials);
                    for closed in [0, 1, specials] {
                        let closers = "</div>".repeat(closed);
                        for tag in ["<a>", "<nobr>", "</a>", "</nobr>", "</i>", "</u>"] {
                            let html = format!(
                                "{head}{middle}</b>{closers}<span>{tag}<sub></span><sup>{after}"
                            );
                            let (got, real) = (estimate(&html), oracle(&html));
                            if got < real {
                                low.push(format!("{html}: estimate {got} < {real}"));
                            }
                        }
                    }
                }
            }
        }
        assert!(low.is_empty(), "{} low: {low:#?}", low.len());
    }

    /// #1815: misnested `<a>` and `<nobr>` with `<object>` and `<td>`
    /// markers and MathML, as recorded in the issue: 10 against 11, and 9
    /// against 11, on main.
    #[test]
    fn misnested_a_and_nobr_with_markers_and_mathml_bound_the_depth() {
        let divs = "<div>".repeat(8);
        let mut low = Vec::new();
        for head in [
            "<input><a><math><b><math><a><i><mi></a></nobr><svg></nobr><object></i><mi><a>",
            "</p></font><nobr><mi><td><b><td></nobr><math><foreignObject><svg><foreignObject></svg></div></b><a><object><p>x</b></p><mi>",
        ] {
            let html = format!("{head}{divs}");
            let (got, real) = (estimate(&html), oracle(&html));
            if got < real {
                low.push(format!("{html}: estimate {got} < {real}"));
            }
        }
        assert!(low.is_empty(), "{low:#?}");
    }

    /// #1815, the root cause: an end tag in SVG or MathML with no HTML
    /// element in `open`, over copies html5ever opened again under the
    /// `<svg>` or `<math>`. html5ever reaches the copy and runs its in-body
    /// rules there; for a copy's name it adopts the copy and pops the
    /// foreign elements above it, so what follows is HTML. The end tags of
    /// other elements, in and out of an integration point, are pinned too.
    #[test]
    fn an_end_tag_in_foreign_content_over_a_copy_bounds_the_depth() {
        let divs = "<div>".repeat(8);
        let mut low = Vec::new();
        for head in [
            "<p><b></p>",
            "<p><b><i></p>",
            "<p><i></p>",
            "<b><p></b>x</p>",
            "<a><b></a>",
        ] {
            for foreign in [
                "<svg>",
                "<math>",
                "<svg><g>",
                "<math><mrow>",
                "<svg><desc>",
                "<math><mi>",
                "<math><foreignObject><svg>",
                "<svg><object>",
                // Text in an integration point reopens the copy inside it, above the `<svg>` or `<math>`, so the
                // end tag pops only that copy (review of #3146).
                "<math><mi>x",
                "<svg><desc>x",
                "<svg><foreignObject>x",
                "<math><mtext>x",
            ] {
                for end in [
                    "</b>", "</i>", "</a>", "</nobr>", "</span>", "</div>", "</svg>",
                ] {
                    for tail in ["<a><object><p>", "<mi><a>", "<span><sub><div>"] {
                        let html = format!("{head}{foreign}{end}{tail}{divs}");
                        let (got, real) = (estimate(&html), oracle(&html));
                        if got < real {
                            low.push(format!("{html}: estimate {got} < {real}"));
                        }
                    }
                }
            }
        }
        assert!(low.is_empty(), "{} low: {low:#?}", low.len());
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2_000))]

        /// The estimate never falls below how deep ammonia really nests.
        #[test]
        fn the_estimate_bounds_the_real_depth(
            tokens in prop::collection::vec(prop::sample::select(TOKENS), 0..120)
        ) {
            let html = tokens.concat();
            let real = oracle(&html);
            prop_assert!(estimate(&html) >= real, "{html}: estimate {} < {real}", estimate(&html));
        }

        /// #1336: under an HTML integration point the scan stops counting
        /// the tags in raw text; it must still bound the real depth there.
        #[test]
        fn foreign_wrapped_raw_text_bounds_the_real_depth(
            point in prop::sample::select(INTEGRATION_POINTS),
            tokens in prop::collection::vec(prop::sample::select(TOKENS), 0..120)
        ) {
            let html = format!("{point}{}", tokens.concat());
            let real = oracle(&html);
            prop_assert!(estimate(&html) >= real, "{html}: estimate {} < {real}", estimate(&html));
        }

        /// #1296: raw text ends where html5ever ends it, so the tags in it
        /// can stop counting once it closes. html5ever's text is what it
        /// serialises between the element's tags (escaped for the RCDATA of
        /// `textarea` and `title`).
        #[test]
        fn raw_text_ends_where_html5ever_ends_it(
            name in prop::sample::select(RAW),
            tokens in prop::collection::vec(prop::sample::select(TOKENS), 0..40)
        ) {
            let content: String = tokens.iter().filter(|t| !t.contains('&')).copied().collect();
            let lower = content.to_ascii_lowercase();
            let close = if name == "script" {
                script_end(&lower)
            } else {
                raw_text_end(&lower, name)
            };
            let text = content.get(..close.unwrap_or(content.len())).unwrap_or_default();
            let text = if matches!(name, "textarea" | "title") {
                text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
            } else {
                text.to_owned()
            };
            let out = ammonia::Builder::empty()
                .add_tags([name])
                .clean_content_tags(std::collections::HashSet::new())
                .clean(&format!("<{name}>{content}"))
                .to_string();
            let want = format!("<{name}>{text}</{name}>");
            prop_assert!(out.starts_with(&want), "{content:?}: {out:?}, want {want:?}");
            if close.is_none() {
                prop_assert_eq!(&out, &want);
            }
        }
    }
}
