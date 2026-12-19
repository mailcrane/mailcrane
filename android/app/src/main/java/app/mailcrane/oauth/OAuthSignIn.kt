package app.mailcrane.oauth

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.SystemClock
import android.util.Log
import androidx.annotation.VisibleForTesting
import androidx.browser.customtabs.CustomTabsIntent
import app.mailcrane.BuildConfig
import app.mailcrane.core.OAuthFailure
import app.mailcrane.core.OAuthProviderConfig
import app.mailcrane.core.oauthBegin
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/** How a sign-in in the browser ended (M3-01). */
sealed interface OAuthResult {
    /** The browser came back with a redirect; the code is being exchanged. A result follows. */
    data object Returned : OAuthResult

    /** Signed in: pass [signInId] to `addAccountGoogle` or `signInAgain`. */
    data class SignedIn(
        val signInId: String,
    ) : OAuthResult

    data class Failed(
        val reason: OAuthFailure?,
    ) : OAuthResult
}

/**
 * A sign-in's result, held until the screen that asked for it takes it (#1150): [attempt] is the sign-in it
 * belongs to, [owner] who started it, [at] when it arrived ([OAuthSignIn.clock]). Memory only: [result] holds a
 * handle to the core's in-memory sign-in, never a token, and is never saved in a bundle or on disk.
 */
data class PendingOAuth(
    val attempt: Long,
    val owner: String?,
    val result: OAuthResult,
    val at: Long,
)

/**
 * Sign-in with OAuth in the system browser (RFC 8252): a Custom Tab, or the default browser if none
 * supports them. Never an in-app web view, so the app never sees the user's provider password.
 * The redirect comes back to [OAuthRedirectActivity], which reports the result into [pending].
 */
object OAuthSignIn {
    /**
     * The redirect URI every provider is registered with: a private-use scheme (RFC 8252 §7.1), the
     * release package. A literal, the same as the core's (`providers/google.rs`): the build's
     * CheckOAuthRedirect compares the two and checks that only release builds route it.
     */
    const val REDIRECT_URI = "app.mailcrane:/oauth2redirect"

    /** Whether this build offers Sign in with Google: release only, see [REDIRECT_URI] (#405). */
    val AVAILABLE: Boolean = BuildConfig.GOOGLE_SIGN_IN

    /** How long a result waits to be taken before it's dropped (#1150). */
    const val PENDING_TTL_MS = 10 * 60 * 1000L

    private val pendingFlow = MutableStateFlow<PendingOAuth?>(null)

    /**
     * The latest sign-in result not yet taken (#1150), or null. A `StateFlow`, so a screen recreated while the
     * browser was in front (a rotation, a theme or font change) still sees a result that arrived meanwhile:
     * results used to go on a `SharedFlow` with no replay, which dropped them when no screen was collecting, so
     * the provider said "signed in" and the app did nothing. A screen [take]s the one meant for it.
     */
    val pending: StateFlow<PendingOAuth?> = pendingFlow.asStateFlow()

    /** The current sign-in, one more each [start]: a result for an older one is dropped (#1150). */
    @Volatile
    var attempt: Long = 0
        private set

    /**
     * Who started the sign-in now open in the browser (#740 review): each screen takes only its own result.
     * Null for one started without an owner (adding an account).
     */
    @Volatile
    var owner: String? = null
        private set

    /** The real clock: time since boot, which the wall clock can't move. Declared before [clock], which starts on it. */
    private val DEFAULT_CLOCK: () -> Long = { SystemClock.elapsedRealtime() }

    /** For the 10-minute expiry; tests swap it. */
    @Volatile
    internal var clock: () -> Long = DEFAULT_CLOCK

    /**
     * Each sign-in's OAuth `state` and the attempt and owner it belongs to (#1150 self-review): a redirect is credited
     * to the sign-in it answers, found by its own `state`, never to whichever started last. The latest few only.
     */
    private val byState = LinkedHashMap<String, Pair<Long, String?>>()

    /**
     * A new sign-in by [owner]: its own attempt, and any result still pending from an older one is cleared, so it
     * can't be applied to this one (#1150). Returns the attempt.
     */
    @Synchronized
    internal fun begin(
        owner: String?,
        state: String? = null,
    ): Long {
        this.owner = owner
        attempt += 1
        pendingFlow.value = null
        if (state != null) {
            byState[state] = attempt to owner
            while (byState.size > MAX_STATES) byState.remove(byState.keys.first())
        }
        return attempt
    }

    /**
     * The attempt and owner of the sign-in [redirect] answers, by its `state`; null for one this process didn't start
     * (forged, or from before a restart, whose in-memory sign-in is gone too).
     */
    @Synchronized
    internal fun attemptFor(redirect: Uri?): Pair<Long, String?>? =
        redirect?.getQueryParameter("state")?.let { byState[it] }

    /** Back to the start, for tests: the process-wide state otherwise leaks from one test into the next. */
    @Synchronized
    internal fun resetForTest() {
        clock = DEFAULT_CLOCK
        pendingFlow.value = null
        byState.clear()
        owner = null
    }

    /**
     * Holds [result] for [forAttempt]'s screen to take (#1150). One for an older sign-in is dropped (logged with no
     * values). A final result replaces the interim [OAuthResult.Returned]; never the other way round.
     */
    @Synchronized
    internal fun report(
        result: OAuthResult,
        forAttempt: Long,
        forOwner: String?,
    ) {
        if (forAttempt != attempt) {
            Log.i(TAG, "a result for a sign-in that isn't the current one was dropped")
            return
        }
        val current = pendingFlow.value
        if (result is OAuthResult.Returned &&
            current != null &&
            current.attempt == forAttempt &&
            current.result !is OAuthResult.Returned
        ) {
            return
        }
        pendingFlow.value = PendingOAuth(forAttempt, forOwner, result, clock())
    }

    /** [report] for [forAttempt] with the current owner, read under the same lock. */
    @Synchronized
    internal fun report(
        result: OAuthResult,
        forAttempt: Long,
    ) = report(result, forAttempt, owner)

    /**
     * The pending result for [attempt] and [owner], taken so no other screen acts on it: null when there's none
     * for them, or it's older than [PENDING_TTL_MS] (then it's dropped). Atomic (compare-and-set), so of two
     * screens showing at once only one gets it.
     */
    fun take(
        attempt: Long,
        owner: String?,
    ): OAuthResult? {
        while (true) {
            val current = pendingFlow.value ?: return null
            if (current.attempt != attempt || current.owner != owner) return null
            if (clock() - current.at !in 0..PENDING_TTL_MS) {
                pendingFlow.compareAndSet(current, null)
                return null
            }
            if (pendingFlow.compareAndSet(current, null)) return current.result
        }
    }

    private const val TAG = "mailcrane-oauth"
    private const val MAX_STATES = 8

    /**
     * Opens the provider's sign-in page. Returns the sign-in's attempt, which the screen keeps and takes its result
     * by (#1150), or null if the sign-in couldn't start or no browser could be opened.
     */
    fun start(
        context: Context,
        provider: OAuthProviderConfig,
        loginHint: String?,
        owner: String? = null,
    ): Long? {
        val url =
            try {
                Uri.parse(oauthBegin(provider, loginHint).url)
            } catch (_: OAuthFailure) {
                return null
            }
        // Begun only once a browser opened, so a failed open doesn't drop another sign-in's held result (#1153 review).
        if (!open(context, url)) return null
        return begin(owner, url.getQueryParameter("state"))
    }

    // The tab opens in a task of its own (#1953 review): MainActivity is singleTask, so a launcher tap brings
    // its task back to MainActivity and closes what's above it, which would close a tab left open there while
    // the user fetched a 2FA code. In its own task it stays in Recents; the redirect still comes back to us.
    @VisibleForTesting
    internal fun open(
        context: Context,
        url: Uri,
    ): Boolean =
        try {
            val tab = CustomTabsIntent.Builder().build()
            tab.intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            tab.launchUrl(context, url)
            true
        } catch (_: ActivityNotFoundException) {
            try {
                context.startActivity(Intent(Intent.ACTION_VIEW, url).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                true
            } catch (_: ActivityNotFoundException) {
                false
            }
        }

    /**
     * Whether [uri] is a redirect to us at all (the core checks the rest, `state` first). Our
     * redirect has no authority (RFC 8252 §7.1), so one naming a host, a port or userinfo is
     * refused, as the core refuses it (#2505); an empty authority (`app.mailcrane:///...`) names
     * none. Any authority text counts, even one Android reads as no host, no port and no userinfo
     * (`app.mailcrane://@/`, `://:/`): the core refuses those too (#2537 review).
     * The path is compared as written, as the core compares it: `/%6Fauth2redirect` isn't ours.
     */
    fun isRedirect(uri: Uri?): Boolean =
        uri != null &&
            uri.scheme == REDIRECT_URI.substringBefore(':') &&
            uri.encodedAuthority.isNullOrEmpty() &&
            uri.encodedPath == REDIRECT_URI.substringAfter(':')

    /**
     * Whether a redirect [isRedirect] accepted answers its sign-in: it carries a code or an error
     * (RFC 6749 §4.1.2). One with neither is ignored, not handed to the core or reported (#2504
     * review): the core refuses it and keeps the sign-in open, so the real redirect that follows
     * must still find its screen waiting.
     *
     * One whose text isn't well-formed UTF-16 is ignored too (#2559): another app can send a lone
     * surrogate, which no browser redirect holds, and the core's string converter would throw on it,
     * outside the `OAuthFailure` the activity catches, and take the app down.
     */
    fun answersSignIn(uri: Uri?): Boolean {
        if (uri == null || !uri.isHierarchical || !isWellFormed(uri.toString())) return false
        // The core trims spaces and C0 controls from both ends of the whole URL first (#2542 review): with no
        // fragment, the end of the URL is the end of the query.
        val query = uri.encodedQuery ?: return false
        return answersInQuery(if (uri.encodedFragment == null) query.trimEnd { it <= ' ' } else query)
    }

    /** Whether every surrogate in [text] is half of a pair, so it encodes to UTF-8 as it is. */
    @VisibleForTesting
    internal fun isWellFormed(text: String): Boolean {
        var i = 0
        while (i < text.length) {
            val c = text[i]
            if (c.isHighSurrogate()) {
                if (i + 1 >= text.length || !text[i + 1].isLowSurrogate()) return false
                i += 2
            } else if (c.isLowSurrogate()) {
                return false
            } else {
                i++
            }
        }
        return true
    }

    /**
     * Whether [rawQuery] carries an `error` or a non-empty first `code`, read as the core's `redirect_query` reads
     * it (#2542), not as [Uri.getQueryParameter] does: that keeps a tab or newline and turns bytes that aren't
     * UTF-8 into U+FFFD, so a code the core reads as empty looked non-empty here, and the screen got `Failed` for a
     * sign-in the core kept open. Names are decoded too: `%65rror` is an `error` to the core.
     */
    @VisibleForTesting
    internal fun answersInQuery(rawQuery: String?): Boolean {
        var codeSeen = false
        var hasCode = false
        for (pair in rawQuery.orEmpty().split('&')) {
            if (pair.isEmpty()) continue
            val key = pair.substringBefore('=')
            val value = if ('=' in pair) pair.substringAfter('=') else ""
            if (formDecodes(key, "error")) return true
            if (!codeSeen && formDecodes(key, "code")) {
                codeSeen = true
                hasCode = formDecodedLength(value) > 0
            }
        }
        return hasCode
    }

    /** Whether [raw] form-decodes to exactly [name]. */
    private fun formDecodes(
        raw: String,
        name: String,
    ): Boolean {
        val bytes = formDecode(raw) ?: return false
        return bytes.contentEquals(name.toByteArray(Charsets.UTF_8)).also { bytes.fill(0) }
    }

    /** How many bytes [raw] form-decodes to: 0 when they aren't UTF-8, as the core makes the value empty then. */
    private fun formDecodedLength(raw: String): Int {
        val bytes = formDecode(raw) ?: return 0
        return bytes.size.also { bytes.fill(0) }
    }

    /**
     * The core's `form_decode`: tabs and newlines dropped first (so one inside an escape doesn't split it), `+` a
     * space, `%XX` a byte, an escape that isn't one kept as it is; null when the bytes aren't UTF-8. It works in one
     * buffer, decoding in place, and wipes that buffer and the one it checks UTF-8 into before it returns (#2558
     * review); the redirect `String` it reads can't be wiped.
     */
    private fun formDecode(raw: String): ByteArray? {
        val buf = raw.toByteArray(Charsets.UTF_8)
        var size = 0
        for (b in buf) {
            if (b != TAB && b != LF && b != CR) buf[size++] = b
        }
        // What is written never runs ahead of what is read, so the bytes still to read stay as they were.
        var n = 0
        var i = 0
        while (i < size) {
            val b = buf[i]
            val hi = if (i + 1 < size) hexValue(buf[i + 1]) else null
            val lo = if (i + 2 < size) hexValue(buf[i + 2]) else null
            when {
                b == PLUS -> buf[n++] = SPACE
                b == PERCENT && hi != null && lo != null -> {
                    buf[n++] = (hi shl 4 or lo).toByte()
                    i += 2
                }
                else -> buf[n++] = b
            }
            i++
        }
        val bytes = buf.copyOf(n)
        buf.fill(0)
        // UTF-8 gives at most one char per byte, so this buffer is big enough.
        val chars = java.nio.CharBuffer.allocate(n)
        val decoder =
            Charsets.UTF_8
                .newDecoder()
                .onMalformedInput(java.nio.charset.CodingErrorAction.REPORT)
                .onUnmappableCharacter(java.nio.charset.CodingErrorAction.REPORT)
        val utf8 =
            !decoder.decode(java.nio.ByteBuffer.wrap(bytes), chars, true).isError &&
                !decoder.flush(chars).isError
        chars.array().fill('\u0000')
        return if (utf8) bytes else null.also { bytes.fill(0) }
    }

    private fun hexValue(b: Byte): Int? =
        when (val c = b.toInt().toChar()) {
            in '0'..'9' -> c - '0'
            in 'a'..'f' -> c - 'a' + 10
            in 'A'..'F' -> c - 'A' + 10
            else -> null
        }

    private const val TAB = '\t'.code.toByte()
    private const val LF = '\n'.code.toByte()
    private const val CR = '\r'.code.toByte()
    private const val PLUS = '+'.code.toByte()
    private const val SPACE = ' '.code.toByte()
    private const val PERCENT = '%'.code.toByte()
}
