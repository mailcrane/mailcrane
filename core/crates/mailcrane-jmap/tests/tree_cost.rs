//! #1519 review: [`tree_cost`] is an upper bound on the memory serde_json
//! takes to parse a body into a `Value` tree, measured by counting every
//! allocation while it parses. The shapes are the ones that cost most per
//! byte of text, and honest answers. One test, so no other test's
//! allocations are counted with it.

#![allow(clippy::expect_used)] // test helpers may panic

use mailcrane_jmap::tree_cost;
use serde_json::{json, Value};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

/// The system allocator, counting the bytes held now and the most held.
struct Counting;

static HELD: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call is passed on to `System` unchanged; only counters are
// updated around it.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract is `System`'s.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            let now = HELD.fetch_add(layout.size(), Ordering::SeqCst) + layout.size();
            PEAK.fetch_max(now, Ordering::SeqCst);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract is `System`'s.
        unsafe { System.dealloc(ptr, layout) };
        HELD.fetch_sub(layout.size(), Ordering::SeqCst);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller's contract is `System`'s.
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            // Counted as both held for a moment, as a move would be.
            let now = HELD.fetch_add(new_size, Ordering::SeqCst) + new_size;
            PEAK.fetch_max(now, Ordering::SeqCst);
            HELD.fetch_sub(layout.size(), Ordering::SeqCst);
        }
        p
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The most memory parsing `body` holds at once, beyond what was held before.
fn parse_peak(body: &[u8]) -> usize {
    let before = HELD.load(Ordering::SeqCst);
    PEAK.store(before, Ordering::SeqCst);
    let parsed = serde_json::from_slice::<Value>(body);
    let peak = PEAK.load(Ordering::SeqCst) - before;
    drop(parsed);
    peak
}

/// `item` repeated into one JSON array of about `len` bytes.
fn array_of(item: &str, len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    out.push(b'[');
    while out.len() + item.len() + 2 < len {
        out.extend_from_slice(item.as_bytes());
        out.push(b',');
    }
    out.extend_from_slice(item.as_bytes());
    out.push(b']');
    out
}

/// One object with `n` members.
fn object_of(n: usize) -> Vec<u8> {
    let members: Vec<String> = (0..n).map(|i| format!(r#""k{i:07}":0"#)).collect();
    format!("{{{}}}", members.join(",")).into_bytes()
}

#[test]
fn tree_cost_bounds_what_parsing_takes() {
    const LEN: usize = 1024 * 1024;
    let escaped = format!(r#"["\n{}"]"#, "a".repeat(LEN));
    let account = json!({
        "name": "shared@example.org",
        "isPersonal": false,
        "isReadOnly": false,
        "accountCapabilities": {
            "urn:ietf:params:jmap:mail": {
                "maxMailboxesPerEmail": null,
                "maxMailboxDepth": 10,
                "maxSizeMailboxName": 490,
                "maxSizeAttachmentsPerEmail": 50_000_000,
                "emailQuerySortOptions": ["receivedAt", "sentAt", "size", "from", "to", "subject"],
                "mayCreateTopLevelMailbox": true,
            },
            "urn:ietf:params:jmap:submission": {"maxDelayedSend": 0, "submissionExtensions": {}},
            "urn:ietf:params:jmap:vacationresponse": {},
        },
    });
    let accounts: serde_json::Map<String, Value> = (0..2000)
        .map(|i| (format!("A{i:06}"), account.clone()))
        .collect();
    let session = serde_json::to_vec(&json!({"accounts": accounts})).expect("json");
    let shapes: Vec<(&str, Vec<u8>)> = vec![
        ("flat", array_of("0", LEN)),
        ("objects", array_of(r#"{"":0}"#, LEN)),
        ("objects of two", array_of(r#"{"":0,"a":0}"#, LEN)),
        ("arrays", array_of("[0]", LEN)),
        ("arrays of five", array_of("[0,0,0,0,0]", LEN)),
        ("empty arrays", array_of("[]", LEN)),
        ("empty objects", array_of("{}", LEN)),
        ("strings", array_of(r#""a""#, LEN)),
        (
            "long strings",
            array_of(&format!(r#""{}""#, "a".repeat(100)), LEN),
        ),
        ("an escaped string", escaped.into_bytes()),
        ("a wide object", object_of(LEN / 12)),
        (
            "deep",
            format!("{}0{}", "[{\"a\":".repeat(60), "}]".repeat(60)).into_bytes(),
        ),
        ("a session of 2000 accounts", session),
    ];
    for (name, body) in shapes {
        let cost = tree_cost(&body);
        let peak = parse_peak(&body);
        assert!(
            peak <= cost,
            "{name}: parsing took {peak} bytes, bound {cost}"
        );
    }
}
