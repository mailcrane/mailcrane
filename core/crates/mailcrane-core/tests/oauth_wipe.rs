//! #2239: a PKCE code verifier (RFC 7636 §4.1) is a secret until its code is
//! exchanged, so its bytes are overwritten before its memory is freed: the
//! verifier itself, each clone of it, and the `PendingAuth` that holds one.
//!
//! The oracle is a spy allocator that copies each block as it is freed:
//! after a drop, no freed block may still hold the verifier. Safe code can't
//! look at memory as it is freed, so the spy is this file's only `unsafe`,
//! test-only, in its own test binary. Every block is zeroed when it is
//! handed out, so copying one at its free reads its spare capacity as
//! zeroes or as what its owner wrote there, never an earlier owner's bytes;
//! the copy is only searched, never trusted for anything else.

#![allow(clippy::expect_used)] // test helpers may panic

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, UnsafeCell};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use mailcrane_core::oauth::pkce::{challenge_s256, CodeVerifier};
use std::future::Future;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use mailcrane_core::oauth::{
    begin, complete, redirect_state, refresh, revoke, OAuthError, OAuthProvider,
};

/// Freed blocks kept per drop, and the bytes kept of each: the longest
/// verifier the RFC allows is 128 characters, and a redirect or a URL
/// holding a code or a verifier runs to a few hundred; a freed block is
/// seen whole up to 1 KiB.
const SLOTS: usize = 4096;
const KEEP: usize = 1024;

struct Spy;

struct Log(UnsafeCell<[[u8; KEEP]; SLOTS]>);
// Each slot is written by the one `dealloc` that reserved it with `NEXT`,
// and read only once the spy is off and the test holds `SERIAL`.
unsafe impl Sync for Log {}

static LOG: Log = Log(UnsafeCell::new([[0; KEEP]; SLOTS]));
#[allow(clippy::declare_interior_mutable_const)]
const NONE: AtomicUsize = AtomicUsize::new(0);
static LENS: [AtomicUsize; SLOTS] = [NONE; SLOTS];
/// Each freed block's whole size, of which `LENS` bytes are kept.
static SIZES: [AtomicUsize; SLOTS] = [NONE; SLOTS];
static NEXT: AtomicUsize = AtomicUsize::new(0);
thread_local! {
    // Only the thread inside `freed_while` is watched: tests run in
    // parallel, and another test's frees (its own copies of a code) must
    // not land in this one's log.
    static ARMED: Cell<bool> = const { Cell::new(false) };
}
static SERIAL: Mutex<()> = Mutex::new(());

unsafe impl GlobalAlloc for Spy {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // Zeroed, so a block holds only what its owner wrote: never what an
        // earlier block at the same address held, freed on a thread the spy
        // doesn't watch (the fake token endpoint's copies of a request).
        System.alloc_zeroed(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if ARMED.try_with(Cell::get).unwrap_or(false) {
            let slot = NEXT.fetch_add(1, Ordering::SeqCst);
            if slot < SLOTS {
                let n = layout.size().min(KEEP);
                let dst = LOG.0.get().cast::<u8>().add(slot * KEEP);
                std::ptr::copy_nonoverlapping(ptr, dst, n);
                LENS[slot].store(n, Ordering::SeqCst);
                SIZES[slot].store(layout.size(), Ordering::SeqCst);
            }
        }
        System.dealloc(ptr, layout)
    }
}

#[global_allocator]
static SPY: Spy = Spy;

/// Runs `f` and returns what it returned with a copy of every block freed
/// while it ran. (`realloc` is the default one, which frees through
/// `dealloc`, so a buffer left behind by a growing string is seen too.)
fn freed_while<R>(f: impl FnOnce() -> R) -> (R, Vec<Vec<u8>>) {
    let (out, blocks) = freed_blocks_while(f);
    (out, blocks.into_iter().map(|b| b.kept).collect())
}

/// A freed block: its size, and a copy of its first `KEEP` bytes.
struct Freed {
    size: usize,
    kept: Vec<u8>,
}

/// [`freed_while`], with each block's size.
fn freed_blocks_while<R>(f: impl FnOnce() -> R) -> (R, Vec<Freed>) {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    NEXT.store(0, Ordering::SeqCst);
    ARMED.set(true);
    let out = f();
    ARMED.set(false);
    let count = NEXT.load(Ordering::SeqCst);
    assert!(
        count <= SLOTS,
        "{count} blocks freed: the log keeps {SLOTS}"
    );
    let log = LOG.0.get().cast::<u8>().cast_const();
    let blocks = (0..count)
        .map(|slot| {
            let n = LENS[slot].load(Ordering::SeqCst);
            // SAFETY: the spy is off, so no `dealloc` writes the log now.
            let kept = unsafe { std::slice::from_raw_parts(log.add(slot * KEEP), n) }.to_vec();
            Freed {
                size: SIZES[slot].load(Ordering::SeqCst),
                kept,
            }
        })
        .collect();
    (out, blocks)
}

fn holds(block: &[u8], secret: &[u8]) -> bool {
    !secret.is_empty() && block.windows(secret.len()).any(|w| w == secret)
}

/// 43 characters, the length `CodeVerifier::random` gives.
const VERIFIER: &str = "wipe-me-0123456789-abcdefghijklmnopqrstuvwx";

fn assert_wiped(blocks: &[Vec<u8>], secret: &str) {
    assert!(
        !blocks.iter().any(|b| holds(b, secret.as_bytes())),
        "a freed block still holds the verifier"
    );
    // The spy saw the verifier's own buffer go: one block its size, zeroed.
    assert!(
        blocks
            .iter()
            .any(|b| b.len() == secret.len() && b.iter().all(|&x| x == 0)),
        "no zeroed block of {} bytes was freed",
        secret.len()
    );
}

#[test]
fn a_dropped_verifier_is_wiped() {
    assert_eq!(VERIFIER.len(), 43);
    let verifier = CodeVerifier::from_string(VERIFIER.to_owned());
    let ((), freed) = freed_while(|| drop(verifier));
    assert_wiped(&freed, VERIFIER);
}

#[test]
fn a_dropped_clone_is_wiped() {
    // The clone goes first, then the original; then the other way round.
    for clone_first in [true, false] {
        let original = CodeVerifier::from_string(VERIFIER.to_owned());
        let clone = original.clone();
        let (first, second) = if clone_first {
            (clone, original)
        } else {
            (original, clone)
        };
        let ((), freed) = freed_while(|| drop(first));
        assert_wiped(&freed, VERIFIER);
        let ((), freed) = freed_while(|| drop(second));
        assert_wiped(&freed, VERIFIER);
    }
}

#[test]
fn the_longest_and_the_empty_verifier_are_wiped() {
    // RFC 7636 §4.1 allows up to 128 characters.
    let longest = "a-b_c.d~".repeat(16);
    assert_eq!(longest.len(), 128);
    let verifier = CodeVerifier::from_string(longest.clone());
    let ((), freed) = freed_while(|| drop(verifier));
    assert_wiped(&freed, &longest);
    // Nothing to wipe, and nothing goes wrong.
    let ((), _) = freed_while(|| drop(CodeVerifier::from_string(String::new())));
}

fn provider() -> OAuthProvider {
    OAuthProvider {
        id: "test".into(),
        authorization_endpoint: url::Url::parse("https://auth.example.org/authorize").expect("url"),
        token_endpoint: url::Url::parse("https://auth.example.org/token").expect("url"),
        client_id: "client-1".into(),
        scopes: vec!["mail".into()],
        redirect_uri: "app.mailcrane:/oauth2redirect".into(),
        extra_auth_params: vec![],
        revocation_endpoint: None,
    }
}

/// Whether a freed block starts with a verifier whose S256 challenge is
/// `challenge`: the test never sees a random verifier, only its challenge.
fn holds_verifier_for(block: &[u8], challenge: &str) -> bool {
    block.windows(43).any(|w| {
        std::str::from_utf8(w).is_ok_and(|s| {
            s.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                && challenge_s256(s) == challenge
        })
    })
}

#[test]
fn a_sign_in_wipes_its_verifier_from_start_to_drop() {
    // Every block freed from `begin` to the drop of its `PendingAuth`: the
    // random bytes' encoding, the verifier, and the pending sign-in itself.
    // The FFI's pending sign-ins (and those that time out of it) are
    // dropped the same way.
    let (challenge, freed) = freed_while(|| {
        let (request, pending) = begin(&provider(), Some("ana@example.org")).expect("begin");
        let challenge = request
            .url
            .query_pairs()
            .find(|(k, _)| k == "code_challenge")
            .map(|(_, v)| v.into_owned())
            .expect("challenge");
        drop(request);
        drop(pending);
        challenge
    });
    assert_eq!(challenge.len(), 43);
    assert!(
        !freed.iter().any(|b| holds_verifier_for(b, &challenge)),
        "a freed block still holds the sign-in's verifier"
    );
}

#[test]
fn reading_a_redirect_wipes_the_decoded_code() {
    // Google's codes hold a percent-escape (`4%2F0A…`), Microsoft's don't
    // (`M.C507_…`); a `+` decodes to a space. Neither the parsed URL nor
    // the decoded code, nor any prefix of it left by a growing buffer, may
    // be freed unwiped (#2239 review).
    for (code, escaped) in [
        (
            "4/secret-code-0123456789-abcdefghijkl",
            "4%2Fsecret-code-0123456789-abcdefghijkl",
        ),
        (
            "M.C507_BAY.2.U.secret-0123456789",
            "M.C507_BAY.2.U.secret-0123456789",
        ),
        ("plus secret code 0123456789", "plus+secret+code+0123456789"),
    ] {
        for redirect in [
            format!("app.mailcrane:/oauth2redirect?code={escaped}&state=s-1"),
            format!("app.mailcrane:/oauth2redirect?state=s-1&code={escaped}"),
        ] {
            let (state, freed) = freed_while(|| redirect_state(&redirect));
            assert_eq!(state.as_deref(), Some("s-1"));
            assert_code_wiped(&freed, code, escaped, &redirect);
        }
    }
}

#[test]
fn a_redirect_that_needs_escaping_is_read_without_leaving_the_code() {
    // `Url::parse` grows its buffer to escape a space or a non-ASCII
    // character, freeing what it has copied so far unwiped: only the part
    // before the query, which holds no code, may be handed to it.
    for redirect in [
        "app.mailcrane:/oauth2redirect?code=4/secret-code-0123456789 abcd&state=s-1",
        "app.mailcrane:/oauth2redirect?code=4/secret-code-0123456789\u{e9}&state=s-1",
        "app.mailcrane:/oauth2redirect?code=4/secret-code-0123456789&error_description=a b&state=s-1",
    ] {
        let (state, freed) = freed_while(|| redirect_state(redirect));
        assert_eq!(state.as_deref(), Some("s-1"), "{redirect}");
        assert_code_wiped(&freed, "4/secret-code-0123456789", "4/secret-code-0123456789", redirect);
    }
}

/// No freed block holds the code, as sent or decoded, or its first 12
/// bytes (what an outgrown decoding buffer would hold).
fn assert_code_wiped(freed: &[Vec<u8>], code: &str, escaped: &str, what: &str) {
    for secret in [code, escaped, &code[..12], &escaped[..12]] {
        assert!(
            !freed.iter().any(|b| holds(b, secret.as_bytes())),
            "a freed block still holds {secret:?}: {what}"
        );
    }
}

#[test]
fn completing_a_sign_in_wipes_the_code_it_read() {
    // A redirect carrying both a code and an error ends in `Denied` before
    // anything is sent, after the code has been read: what `complete` frees
    // is only its own parsing.
    let (request, pending) = begin(&provider(), None).expect("begin");
    let state = request
        .url
        .query_pairs()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v.into_owned())
        .expect("state");
    let escaped = "4%2Fsecret-code-0123456789-abcdefghijkl";
    let redirect =
        format!("app.mailcrane:/oauth2redirect?code={escaped}&error=access_denied&state={state}");
    let (outcome, freed) = freed_while(|| {
        let future = std::pin::pin!(complete(&pending, &redirect, &[], Duration::from_secs(1)));
        match future.poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(outcome) => outcome.map(drop),
            Poll::Pending => panic!("complete waited on something"),
        }
    });
    assert!(matches!(outcome, Err(OAuthError::Denied)), "{outcome:?}");
    assert_code_wiped(
        &freed,
        "4/secret-code-0123456789-abcdefghijkl",
        escaped,
        &redirect,
    );
}

#[test]
fn a_redirect_with_whitespace_at_its_ends_or_tabs_within_still_matches() {
    // The URL Standard's parser trims C0 controls and spaces at the ends
    // and drops tabs and newlines anywhere; a pasted or shared redirect
    // may carry them.
    for redirect in [
        "app.mailcrane:/oauth2redirect?code=abc&state=s-1\n",
        " app.mailcrane:/oauth2redirect?code=abc&state=s-1 ",
        "app.mailcrane:/oauth2redirect?code=abc&st\tate=s-\r\n1",
        "app.mailcrane:/oauth2redirect?code=abc&state=s%\n2D1",
        "app.mailcrane:/oauth2redirect?code=abc&state=s%2\tD1",
    ] {
        assert_eq!(
            redirect_state(redirect).as_deref(),
            Some("s-1"),
            "{redirect:?}"
        );
    }
}

#[test]
fn a_denial_whose_description_holds_any_character_is_still_a_denial() {
    // RFC 3986 lets `'` stand unescaped in a query; a browser may hand on
    // a space or non-ASCII as typed. None of them is a forged redirect.
    let (request, pending) = begin(&provider(), None).expect("begin");
    let state = request
        .url
        .query_pairs()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v.into_owned())
        .expect("state");
    for description in [
        "user+didn't+consent",
        "a|b^{c}`d\\e",
        "not now",
        "pas d\u{e9}j\u{e0}",
    ] {
        let redirect = format!(
            "app.mailcrane:/oauth2redirect?error=access_denied&error_description={description}&state={state}"
        );
        assert_eq!(
            redirect_state(&redirect).as_deref(),
            Some(state.as_str()),
            "{redirect}"
        );
        let future = std::pin::pin!(complete(&pending, &redirect, &[], Duration::from_secs(1)));
        match future.poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(outcome) => {
                assert!(
                    matches!(outcome, Err(OAuthError::Denied)),
                    "{redirect}: {outcome:?}"
                );
            }
            Poll::Pending => panic!("complete waited on something"),
        }
    }
}

/// The fake token endpoint, on a runtime of its own: its tasks run on that
/// runtime's threads, so what it frees (its own copies of what it was sent)
/// is never in the log. The request is made on the test's thread, where
/// hyper's connection task runs too.
struct Endpoint {
    server: mailcrane_testkit::FakeTokenEndpoint,
    _runtime: tokio::runtime::Runtime,
}

impl Endpoint {
    fn start() -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("runtime");
        let server = runtime
            .block_on(mailcrane_testkit::FakeTokenEndpoint::start())
            .expect("server");
        Self {
            server,
            _runtime: runtime,
        }
    }

    fn provider(&self) -> OAuthProvider {
        OAuthProvider {
            token_endpoint: url::Url::parse(&self.server.token_url()).expect("url"),
            revocation_endpoint: url::Url::parse(&self.server.revoke_url()).ok(),
            ..provider()
        }
    }

    fn roots(&self) -> Vec<Vec<u8>> {
        vec![self.server.root_cert_der().to_vec()]
    }
}

/// Runs `future` to its end on the calling thread.
fn on_this_thread<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(future)
}

const T: Duration = Duration::from_secs(10);

/// Signs in at `endpoint`: the code's challenge, and the refresh token.
fn signed_in(endpoint: &Endpoint) -> (String, zeroize::Zeroizing<String>) {
    let (request, pending) = begin(&endpoint.provider(), None).expect("begin");
    let challenge = request
        .url
        .query_pairs()
        .find(|(k, _)| k == "code_challenge")
        .map(|(_, v)| v.into_owned())
        .expect("challenge");
    let code = endpoint
        .server
        .authorize(&challenge, "app.mailcrane:/oauth2redirect", "client-1");
    let redirect = format!(
        "app.mailcrane:/oauth2redirect?code={code}&state={}",
        request.state
    );
    let tokens =
        on_this_thread(complete(&pending, &redirect, &endpoint.roots(), T)).expect("tokens");
    let refresh = zeroize::Zeroizing::new(tokens.refresh_token.clone().expect("refresh token"));
    (challenge, refresh)
}

fn assert_not_left(freed: &[Vec<u8>], secret: &str, what: &str) {
    assert!(
        !freed.iter().any(|b| holds(b, secret.as_bytes())),
        "a freed block still holds the {what}"
    );
}

#[test]
fn a_refresh_wipes_the_request_body_it_sent() {
    // #2398: the body holds the refresh token; it is wiped once it has been
    // sent, and so is every buffer it outgrew while it was built.
    let endpoint = Endpoint::start();
    let (_, refresh_token) = signed_in(&endpoint);
    let roots = endpoint.roots();
    let provider = endpoint.provider();
    let (tokens, freed) =
        freed_while(|| on_this_thread(refresh(&provider, &refresh_token, &roots, T)).map(drop));
    tokens.expect("refreshed");
    assert_not_left(&freed, &refresh_token, "refresh token");
    // The spy saw the body go, on this thread: one block its exact size
    // (it is sized up front), zeroed.
    let body = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("grant_type", "refresh_token")
        .append_pair("refresh_token", &refresh_token)
        .append_pair("client_id", "client-1")
        .finish();
    assert!(
        freed
            .iter()
            .any(|b| b.len() == body.len() && b.iter().all(|&x| x == 0)),
        "no zeroed block of {} bytes was freed",
        body.len()
    );
}

#[test]
fn a_revocation_wipes_the_request_body_it_sent() {
    let endpoint = Endpoint::start();
    let (_, refresh_token) = signed_in(&endpoint);
    let roots = endpoint.roots();
    let provider = endpoint.provider();
    let (revoked, freed) =
        freed_while(|| on_this_thread(revoke(&provider, &refresh_token, &roots, T)));
    revoked.expect("revoked");
    assert_eq!(endpoint.server.revoked(), [refresh_token.as_str()]);
    assert_not_left(&freed, &refresh_token, "refresh token");
}

#[test]
fn a_code_exchange_wipes_the_request_body_it_sent() {
    // The body holds the code and the verifier.
    let endpoint = Endpoint::start();
    let provider = endpoint.provider();
    let roots = endpoint.roots();
    let (request, pending) = begin(&provider, None).expect("begin");
    let challenge = request
        .url
        .query_pairs()
        .find(|(k, _)| k == "code_challenge")
        .map(|(_, v)| v.into_owned())
        .expect("challenge");
    let code = endpoint
        .server
        .authorize(&challenge, "app.mailcrane:/oauth2redirect", "client-1");
    let redirect = format!(
        "app.mailcrane:/oauth2redirect?code={code}&state={}",
        request.state
    );
    let (tokens, freed) =
        freed_while(|| on_this_thread(complete(&pending, &redirect, &roots, T)).map(drop));
    tokens.expect("tokens");
    assert_not_left(&freed, &code, "code");
    assert!(
        !freed.iter().any(|b| holds_verifier_for(b, &challenge)),
        "a freed block still holds the verifier"
    );
}

// #2415: the token endpoint's reply holds the new access token, and on a
// code exchange or a rotating refresh a new refresh token. The core reads it
// into one buffer that is wiped when dropped, sized up front so it never
// grows and leaves a copy behind.

/// Signs in at `endpoint`, returning the new access and refresh tokens:
/// copies made in `Zeroizing` buffers, so what the spy sees freed is only
/// what the sign-in itself freed.
fn signed_in_tokens(
    endpoint: &Endpoint,
) -> (zeroize::Zeroizing<String>, zeroize::Zeroizing<String>) {
    let (request, pending) = begin(&endpoint.provider(), None).expect("begin");
    let challenge = request
        .url
        .query_pairs()
        .find(|(k, _)| k == "code_challenge")
        .map(|(_, v)| v.into_owned())
        .expect("challenge");
    let code = endpoint
        .server
        .authorize(&challenge, "app.mailcrane:/oauth2redirect", "client-1");
    let redirect = format!(
        "app.mailcrane:/oauth2redirect?code={code}&state={}",
        request.state
    );
    let tokens =
        on_this_thread(complete(&pending, &redirect, &endpoint.roots(), T)).expect("tokens");
    (
        zeroize::Zeroizing::new(tokens.access_token.clone()),
        zeroize::Zeroizing::new(tokens.refresh_token.clone().expect("refresh token")),
    )
}

/// Whether `block` holds HTTP or TLS framing from its first byte, so is the
/// connection's, not the core's: the core keeps only the de-framed body,
/// which never starts with any of these. Out of reach (#2415): hyper's read
/// buffer (8 KiB, grown to 16 KiB for a big reply) holds the reply from its
/// status line on; rustls copies each TLS record's plaintext into a block of
/// its own, which starts with the status line or, for a record that opens
/// with a chunk, its size line; and rustls' incoming buffer (4 KiB and up)
/// holds whole records from their header (`17 03 03`, application data),
/// decrypted in place. The app owns none of them and can't wipe them: they
/// go, unwiped, when the connection is dropped at the end of the request.
/// Found by this file's tests on their first run, which listed each freed
/// block holding a token with its size and first bytes: 8192 and 16384
/// bytes from `HTTP/1.1 `; 116 to 244 bytes (a record's plaintext) from
/// `HTTP/1.1 `, 47 to 175 bytes from a chunk-size line; 4096 bytes from
/// `17 03 03`. The raw replies below are written so that every TLS record
/// opens with framing: a part never passes a record's 16 KiB, except a
/// `Content-Length` body that holds no secret past its first record.
///
/// Also hyper's read buffer once it has grown for a reply at the limit
/// (#2552): 122880 bytes (120 KiB), more than the core ever allocates for a
/// reply (`read_body` sizes its one buffer to the `Content-Length` or the
/// 64 KiB limit, and never grows it). It is a `bytes::BytesMut` freed when the
/// body is dropped (stack: `bytes::bytes_mut::release_shared`, from
/// `read_body`'s end), and it starts with the status line when the earlier
/// reads were not yet reused, or, once its front is reused for a later read,
/// with the reply's padding, the token lower in the same block: that is
/// the shape that failed on a Linux runner. The core's own block for such a
/// reply is exactly the limit and starts with the body's `{`; so a block over
/// the limit that starts with the padding (`p`, as the reply here is built)
/// is the connection's. A block over the limit that starts any other way,
/// such as a regrown copy of the body, is still reported.
fn connection_buffer(block: &Freed) -> bool {
    const REPLY_LIMIT: usize = 64 * 1024;
    if block.size > REPLY_LIMIT && block.kept.first() == Some(&b'p') {
        return true;
    }
    let chunk_size_line = {
        let digits = block
            .kept
            .iter()
            .take_while(|b| b.is_ascii_hexdigit())
            .count();
        digits > 0 && block.kept.get(digits..digits + 2) == Some(b"\r\n".as_slice())
    };
    block.kept.starts_with(b"HTTP/1.1 ")
        || block.kept.starts_with(&[0x17, 0x03, 0x03])
        || chunk_size_line
}

/// No freed block of the core's holds `secret`; the failure names each one
/// that does, with its size and first bytes.
fn assert_none_holds(freed: &[Freed], secret: &[u8], what: &str) {
    let found: Vec<String> = freed
        .iter()
        .filter(|b| !connection_buffer(b) && holds(&b.kept, secret))
        .map(|b| {
            let head = &b.kept[..b.kept.len().min(48)];
            format!("{} bytes: {:?}", b.size, String::from_utf8_lossy(head))
        })
        .collect();
    assert!(
        found.is_empty(),
        "freed blocks still hold the {what}: {found:#?}"
    );
}

#[test]
fn a_code_exchange_wipes_the_reply_it_received() {
    let endpoint = Endpoint::start();
    let ((access, refresh), freed) = freed_blocks_while(|| signed_in_tokens(&endpoint));
    assert!(access.starts_with("access-") && refresh.starts_with("refresh-"));
    assert_none_holds(&freed, access.as_bytes(), "access token");
    assert_none_holds(&freed, refresh.as_bytes(), "refresh token");
}

#[test]
fn a_rotating_refresh_wipes_the_reply_it_received() {
    let endpoint = Endpoint::start();
    endpoint.server.rotate_refresh_tokens();
    let (_, old) = signed_in(&endpoint);
    let roots = endpoint.roots();
    let provider = endpoint.provider();
    let ((access, refresh), freed) = freed_blocks_while(|| {
        let tokens = on_this_thread(refresh(&provider, &old, &roots, T)).expect("refreshed");
        (
            zeroize::Zeroizing::new(tokens.access_token.clone()),
            zeroize::Zeroizing::new(tokens.refresh_token.clone().expect("rotated")),
        )
    });
    assert_ne!(*refresh, *old);
    assert_eq!(
        endpoint.server.issued_refresh_tokens().last(),
        Some(&*refresh)
    );
    assert_none_holds(&freed, access.as_bytes(), "access token");
    assert_none_holds(&freed, refresh.as_bytes(), "refresh token");
}

/// Tokens no other block could hold by chance.
const RAW_ACCESS: &str = "raw-access-token-2415-0123456789abcdefghijklmnop";
const RAW_REFRESH: &str = "raw-refresh-token-2415-qrstuvwxyz9876543210";

fn raw_tokens_body() -> String {
    format!(
        r#"{{"access_token":"{RAW_ACCESS}","token_type":"Bearer","expires_in":3600,"refresh_token":"{RAW_REFRESH}"}}"#
    )
}

/// A refresh's new access token and refresh token, if any.
type RawOutcome = Result<
    (
        zeroize::Zeroizing<String>,
        Option<zeroize::Zeroizing<String>>,
    ),
    OAuthError,
>;

/// Refreshes at `endpoint`, which answers with `reply`: the outcome (the
/// tokens, if any, copied into `Zeroizing` buffers) and the blocks freed.
fn refreshed_by_raw(
    endpoint: &Endpoint,
    reply: mailcrane_testkit::RawReply,
    timeout: Duration,
) -> (RawOutcome, Vec<Freed>) {
    endpoint.server.reply_raw(Some(reply));
    let roots = endpoint.roots();
    let provider = endpoint.provider();
    freed_blocks_while(|| {
        on_this_thread(refresh(&provider, "old-refresh", &roots, timeout)).map(|tokens| {
            (
                zeroize::Zeroizing::new(tokens.access_token.clone()),
                tokens.refresh_token.clone().map(zeroize::Zeroizing::new),
            )
        })
    })
}

#[test]
fn a_reply_with_a_length_or_chunked_leaves_no_token() {
    use mailcrane_testkit::RawReply;
    let endpoint = Endpoint::start();
    let body = raw_tokens_body();
    let bytes = body.as_bytes();
    let (head, tail) = bytes.split_at(bytes.len() / 2);
    let one_byte_chunks: Vec<&[u8]> = bytes.chunks(1).collect();
    for (what, reply) in [
        ("content-length", RawReply::with_length(200, bytes)),
        ("one chunk", RawReply::chunked(200, &[bytes])),
        ("two chunks", RawReply::chunked(200, &[head, tail])),
        ("1-byte chunks", RawReply::chunked(200, &one_byte_chunks)),
        (
            "more sent than its length",
            RawReply::with_declared_length(200, bytes.len(), &[bytes, b"trailing junk"].concat()),
        ),
    ] {
        let (outcome, freed) = refreshed_by_raw(&endpoint, reply, T);
        let (access, refresh) = outcome.unwrap_or_else(|e| panic!("{what}: {e:?}"));
        assert_eq!(access.as_str(), RAW_ACCESS, "{what}");
        assert_eq!(
            refresh.as_deref().map(String::as_str),
            Some(RAW_REFRESH),
            "{what}"
        );
        assert_none_holds(
            &freed,
            RAW_ACCESS.as_bytes(),
            &format!("access token ({what})"),
        );
        assert_none_holds(
            &freed,
            RAW_REFRESH.as_bytes(),
            &format!("refresh token ({what})"),
        );
    }
}

/// Tokens with a `/`, which some encoders write as `\/` (Google's refresh
/// tokens start with `1//`).
const SLASH_ACCESS: &str = "ya29.raw/access/2415/0123456789abcdefghijkl";
const SLASH_REFRESH: &str = "1//raw-refresh-2415/qrstuvwxyz9876543210";

#[test]
fn a_token_with_an_escaped_slash_is_decoded_without_leaving_it() {
    use mailcrane_testkit::RawReply;
    let endpoint = Endpoint::start();
    let escape = |t: &str| t.replace('/', "\\/");
    let body = format!(
        r#"{{"access_token":"{}","token_type":"Bearer","refresh_token":"{}"}}"#,
        escape(SLASH_ACCESS),
        escape(SLASH_REFRESH)
    );
    let bytes = body.as_bytes();
    let (head, tail) = bytes.split_at(bytes.len() / 2);
    for (what, reply) in [
        ("content-length", RawReply::with_length(200, bytes)),
        ("two chunks", RawReply::chunked(200, &[head, tail])),
    ] {
        let (outcome, freed) = refreshed_by_raw(&endpoint, reply, T);
        let (access, refresh) = outcome.unwrap_or_else(|e| panic!("{what}: {e:?}"));
        assert_eq!(access.as_str(), SLASH_ACCESS, "{what}");
        assert_eq!(
            refresh.as_deref().map(String::as_str),
            Some(SLASH_REFRESH),
            "{what}"
        );
        for secret in [SLASH_ACCESS, SLASH_REFRESH] {
            assert_none_holds(&freed, secret.as_bytes(), &format!("{secret} ({what})"));
            assert_none_holds(
                &freed,
                escape(secret).as_bytes(),
                &format!("escaped {secret} ({what})"),
            );
        }
    }
}

#[test]
fn a_whole_reply_followed_by_more_is_refused_and_wiped() {
    use mailcrane_testkit::RawReply;
    let endpoint = Endpoint::start();
    let body = format!("{}<!-- cache -->", raw_tokens_body());
    let bytes = body.as_bytes();
    let (head, tail) = bytes.split_at(bytes.len() / 2);
    for (what, reply) in [
        ("content-length", RawReply::with_length(200, bytes)),
        ("two chunks", RawReply::chunked(200, &[head, tail])),
    ] {
        let (outcome, freed) = refreshed_by_raw(&endpoint, reply, T);
        assert_eq!(outcome.err(), Some(OAuthError::Malformed), "{what}");
        assert_none_holds(
            &freed,
            RAW_ACCESS.as_bytes(),
            &format!("access token ({what})"),
        );
        assert_none_holds(
            &freed,
            RAW_REFRESH.as_bytes(),
            &format!("refresh token ({what})"),
        );
    }
    // Whitespace after the value is allowed (RFC 8259 §2).
    let body = format!("{} \r\n\t", raw_tokens_body());
    let (outcome, _) = refreshed_by_raw(&endpoint, RawReply::with_length(200, body.as_bytes()), T);
    assert!(outcome.is_ok(), "{outcome:?}");
}

/// Tokens with characters RFC 6749 allows in a token (Appendix A, VSCHAR)
/// that common encoders write as `\u` escapes: System.Text.Json writes `+`
/// as `\u002B`, Gson writes `=` as `\u003d` (#2418 review). With a quote
/// and a backslash, which JSON always escapes.
const ESCAPED_ACCESS: &str = r#"esc-access+2415+0123456789abcdef=="#;
const ESCAPED_REFRESH: &str = r#"esc-refresh"2415\qrstuvwxyz+98765="#;

#[test]
fn a_token_with_any_json_escape_is_decoded_without_leaving_it() {
    use mailcrane_testkit::RawReply;
    let endpoint = Endpoint::start();
    let escape = |t: &str| {
        t.replace('\\', r"\\")
            .replace('"', r#"\""#)
            .replace('+', r"\u002B")
            .replace('=', r"\u003d")
    };
    let body = format!(
        r#"{{"access_token":"{}","token_type":"Bearer","refresh_token":"{}"}}"#,
        escape(ESCAPED_ACCESS),
        escape(ESCAPED_REFRESH)
    );
    let bytes = body.as_bytes();
    let (head, tail) = bytes.split_at(bytes.len() / 2);
    for (what, reply) in [
        ("content-length", RawReply::with_length(200, bytes)),
        ("two chunks", RawReply::chunked(200, &[head, tail])),
    ] {
        let (outcome, freed) = refreshed_by_raw(&endpoint, reply, T);
        let (access, refresh) = outcome.unwrap_or_else(|e| panic!("{what}: {e:?}"));
        assert_eq!(access.as_str(), ESCAPED_ACCESS, "{what}");
        assert_eq!(
            refresh.as_deref().map(String::as_str),
            Some(ESCAPED_REFRESH),
            "{what}"
        );
        for secret in [ESCAPED_ACCESS, ESCAPED_REFRESH] {
            assert_none_holds(&freed, secret.as_bytes(), &format!("{secret} ({what})"));
            assert_none_holds(
                &freed,
                escape(secret).as_bytes(),
                &format!("escaped {secret} ({what})"),
            );
        }
    }
}

/// A 2xx reply whose JSON breaks after the tokens, or repeats a token's
/// key, is read as far as it goes: every token string built on the way is
/// wiped (#2418 review, #2417).
#[test]
fn a_broken_or_repeated_reply_leaves_no_token() {
    use mailcrane_testkit::RawReply;
    let endpoint = Endpoint::start();
    let tokens = format!(
        r#""access_token":"{RAW_ACCESS}","token_type":"Bearer","refresh_token":"{RAW_REFRESH}""#
    );
    for (what, body) in [
        (
            "a trailing comma",
            format!(r#"{{{tokens},"expires_in":3600,}}"#),
        ),
        ("a bad value after", format!(r#"{{{tokens},"x":tru}}"#)),
        ("a bad escape after", format!(r#"{{{tokens},"x":"\q"}}"#)),
        ("no closing brace", format!("{{{tokens}")),
        (
            "a nested value cut",
            format!(r#"{{{tokens},"x":[{{"y":"z"}}"#),
        ),
    ] {
        let (outcome, freed) =
            refreshed_by_raw(&endpoint, RawReply::with_length(200, body.as_bytes()), T);
        assert_eq!(outcome.err(), Some(OAuthError::Malformed), "{what}");
        assert_none_holds(
            &freed,
            RAW_ACCESS.as_bytes(),
            &format!("access token ({what})"),
        );
        assert_none_holds(
            &freed,
            RAW_REFRESH.as_bytes(),
            &format!("refresh token ({what})"),
        );
    }
    // A repeated key: the last one counts, as before, and the earlier
    // value is wiped when it is replaced.
    let body = format!(
        r#"{{"refresh_token":"{RAW_REFRESH}","access_token":"{RAW_ACCESS}","token_type":"Bearer","access_token":"second-access","refresh_token":"second-refresh"}}"#
    );
    let (outcome, freed) =
        refreshed_by_raw(&endpoint, RawReply::with_length(200, body.as_bytes()), T);
    let (access, refresh) = outcome.expect("a repeated key");
    assert_eq!(access.as_str(), "second-access");
    assert_eq!(
        refresh.as_deref().map(String::as_str),
        Some("second-refresh")
    );
    assert_none_holds(&freed, RAW_ACCESS.as_bytes(), "replaced access token");
    assert_none_holds(&freed, RAW_REFRESH.as_bytes(), "replaced refresh token");
}

/// 32 bytes no other block could hold by chance.
const MARKER: &str = "marker-2415-ABCDEFGHIJKLMNOPQRS-";

#[test]
fn a_reply_of_the_limit_is_read_and_one_byte_more_is_refused_and_wiped() {
    use mailcrane_testkit::RawReply;
    const LIMIT: usize = 64 * 1024;
    let endpoint = Endpoint::start();
    // A token reply padded to exactly the limit.
    let start = format!(r#"{{"access_token":"{RAW_ACCESS}","token_type":"Bearer","pad":""#);
    let end = r#""}"#;
    let pad = "p".repeat(LIMIT - start.len() - end.len());
    let at_limit = format!("{start}{pad}{end}");
    assert_eq!(at_limit.len(), LIMIT);
    let half = at_limit.len() / 2;
    for (what, reply) in [
        (
            "content-length",
            RawReply::with_length(200, at_limit.as_bytes()),
        ),
        (
            "chunked",
            RawReply::chunked(
                200,
                &[&at_limit.as_bytes()[..half], &at_limit.as_bytes()[half..]],
            ),
        ),
    ] {
        let (outcome, freed) = refreshed_by_raw(&endpoint, reply, T);
        let (access, _) = outcome.unwrap_or_else(|e| panic!("{what}: {e:?}"));
        assert_eq!(access.as_str(), RAW_ACCESS, "{what}");
        assert_none_holds(
            &freed,
            RAW_ACCESS.as_bytes(),
            &format!("access token ({what})"),
        );
    }
    // One byte over: a marker repeated, never read past the limit, and what
    // was read of it is wiped. Chunks of at most 16000 bytes, so each comes
    // in a TLS record of its own (see `connection_buffer`).
    let over = MARKER.repeat(LIMIT / MARKER.len() + 1);
    let over = &over.as_bytes()[..LIMIT + 1];
    for (what, reply) in [
        (
            "16000-byte chunks",
            RawReply::chunked(200, &over.chunks(16000).collect::<Vec<_>>()),
        ),
        (
            "1 KiB chunks",
            RawReply::chunked(200, &over.chunks(1024).collect::<Vec<_>>()),
        ),
        // The header alone is enough to refuse it: nothing is read.
        (
            "a length one over",
            RawReply::with_declared_length(200, LIMIT + 1, &over[..1024]),
        ),
        // The header alone is enough to refuse it.
        (
            "a far larger length",
            RawReply::with_declared_length(200, usize::MAX / 2, &over[..1024]),
        ),
    ] {
        let (outcome, freed) = refreshed_by_raw(&endpoint, reply, T);
        assert!(
            matches!(outcome, Err(OAuthError::Malformed)),
            "{what}: {outcome:?}"
        );
        assert_none_holds(
            &freed,
            MARKER.as_bytes(),
            &format!("oversize body ({what})"),
        );
    }
}

#[test]
fn an_error_or_a_body_that_is_not_json_leaves_none_of_it() {
    use mailcrane_testkit::RawReply;
    let endpoint = Endpoint::start();
    let error = format!(r#"{{"error":"invalid_grant","error_description":"{MARKER}"}}"#);
    let page = format!("<html><body>{MARKER}</body></html>");
    for (what, reply, expected) in [
        (
            "a 400",
            RawReply::with_length(400, error.as_bytes()),
            OAuthError::ReauthRequired,
        ),
        (
            "a 503",
            RawReply::with_length(503, page.as_bytes()),
            OAuthError::Network,
        ),
        (
            "a 200 page",
            RawReply::with_length(200, page.as_bytes()),
            OAuthError::Malformed,
        ),
        (
            "a chunked 200 page",
            RawReply::chunked(200, &[page.as_bytes()]),
            OAuthError::Malformed,
        ),
        // Two chunks: two frames, which a collecting read would join in a
        // copy of its own.
        (
            "a 400 in two chunks",
            RawReply::chunked(400, &[&error.as_bytes()[..8], &error.as_bytes()[8..]]),
            OAuthError::ReauthRequired,
        ),
        (
            "a 200 page in two chunks",
            RawReply::chunked(200, &[&page.as_bytes()[..6], &page.as_bytes()[6..]]),
            OAuthError::Malformed,
        ),
    ] {
        let (outcome, freed) = refreshed_by_raw(&endpoint, reply, T);
        assert_eq!(outcome.err(), Some(expected), "{what}");
        assert_none_holds(&freed, MARKER.as_bytes(), &format!("body ({what})"));
    }
}

#[test]
fn an_empty_reply_is_read_without_a_panic() {
    use mailcrane_testkit::RawReply;
    let endpoint = Endpoint::start();
    for (what, reply) in [
        ("204", RawReply::with_length(204, b"")),
        ("content-length 0", RawReply::with_length(200, b"")),
        (
            "a zero-length first chunk",
            RawReply::chunked(200, &[b"", b"{}"]),
        ),
    ] {
        let (outcome, _) = refreshed_by_raw(&endpoint, reply, T);
        assert!(
            matches!(outcome, Err(OAuthError::Malformed)),
            "{what}: {outcome:?}"
        );
    }
}

#[test]
fn a_reply_that_stalls_mid_body_leaves_none_of_what_came() {
    use mailcrane_testkit::RawReply;
    let endpoint = Endpoint::start();
    let body = raw_tokens_body();
    // Cut inside the access token: its first half has arrived.
    let cut = body.find(RAW_ACCESS).expect("token") + RAW_ACCESS.len() / 2;
    let came = &RAW_ACCESS[..RAW_ACCESS.len() / 2];
    for mut reply in [
        RawReply::with_declared_length(200, body.len(), &body.as_bytes()[..cut]),
        RawReply::chunked(200, &[&body.as_bytes()[..cut]]),
    ] {
        if reply.parts.len() > 1 {
            // Chunked: the chunk has come, the end never does.
            reply.parts.pop();
        }
        reply.stall = true;
        let (outcome, freed) = refreshed_by_raw(&endpoint, reply, Duration::from_millis(500));
        assert!(matches!(outcome, Err(OAuthError::Network)), "{outcome:?}");
        assert_none_holds(&freed, came.as_bytes(), "first half of the access token");
    }
}

/// #2552: what `connection_buffer` excuses of a block over the reply limit,
/// and what it still reports.
#[test]
fn only_a_block_over_the_limit_that_is_not_the_core_s_is_the_connection_s() {
    let hyper_reused = Freed {
        size: 122_880,
        kept: b"pppppppp".to_vec(),
    };
    assert!(connection_buffer(&hyper_reused));
    // The core's own buffer for a reply at the limit: the limit exactly,
    // starting with the body.
    let core = Freed {
        size: 64 * 1024,
        kept: b"{\"access_token\":\"x\"".to_vec(),
    };
    assert!(!connection_buffer(&core));
    // Exactly the limit, even when it starts with padding: the core's shape.
    let at_limit = Freed {
        size: 64 * 1024,
        kept: b"pppppppp".to_vec(),
    };
    assert!(!connection_buffer(&at_limit));
    // hyper's block that still starts with the status line.
    let with_status = Freed {
        size: 122_880,
        kept: b"HTTP/1.1 200 Reply\r\n".to_vec(),
    };
    assert!(connection_buffer(&with_status));
    // A copy of the body that grew past the limit would still be reported.
    let grown = Freed {
        size: 122_880,
        kept: b"{\"access_token\":\"x\"".to_vec(),
    };
    assert!(!connection_buffer(&grown));
}
