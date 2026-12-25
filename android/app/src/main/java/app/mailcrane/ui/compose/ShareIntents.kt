package app.mailcrane.ui.compose

import android.content.Intent
import android.content.res.Resources
import android.net.Uri
import android.os.Bundle
import androidx.core.content.IntentCompat
import androidx.core.os.BundleCompat
import app.mailcrane.R
import app.mailcrane.core.wellFormedUtf16
import java.io.ByteArrayOutputStream
import java.text.NumberFormat

/*
 * Shares and mail links from other apps (#1341). Any app on the phone, any web page and any email sender can make
 * these, with anything in them, so everything read here is hostile input: it only ever fills Compose in, for the user
 * to check and send. Nothing read here is logged, only counts.
 */

/** A raw `mailto:` link longer than this is refused whole (#1341). */
internal const val MAX_MAILTO_CHARS = 64 * 1024

/** More recipients than this, across To, Cc and Bcc, refuse the whole share or link (#1341). */
internal const val MAX_SHARED_RECIPIENTS = 100

/** A subject is cut to this many characters (#1341). */
internal const val MAX_SHARED_SUBJECT = 1_000

/** A body is cut to this many characters, and the user is told (#1341). */
internal const val MAX_SHARED_BODY = 50_000

/** An address longer than this is dropped (RFC 5321 §4.5.3.1 allows 64 + 1 + 255 octets). */
internal const val MAX_SHARED_ADDRESS = 320

/**
 * At most this many shared file links are kept in a share (#1341): [readAttachments] refuses those past
 * [MAX_SHARED_FILES] by name, and this bounds what the saved state holds (the Binder limit).
 */
internal const val MAX_KEPT_SHARED_URIS = MAX_SHARED_FILES + 1

/** A shared file link longer than this is dropped: no real provider makes one, and it would bloat the saved state. */
internal const val MAX_SHARED_URI_CHARS = 1_024

/** What a `mailto:` link gives (#1341). */
sealed interface MailtoResult {
    /** Compose filled in with the link's fields. */
    data class Prefill(
        val prefill: ComposePrefill,
    ) : MailtoResult

    /** Too long, or too many recipients: nothing opens, and the user is told. */
    data object Refused : MailtoResult
}

/** A share or mail link another app sent (#1341). */
sealed interface ShareRequest {
    /** Open Compose with [prefill]. */
    data class Open(
        val prefill: ComposePrefill,
    ) : ShareRequest

    /** A mail link over the limits: nothing opens, and the user is told. */
    data object Refused : ShareRequest
}

/**
 * The fields of a `mailto:` link (RFC 6068 §2): the addresses before `?`, then `to`, `cc`, `bcc`, `subject` and
 * `body`, whose names ignore case (§2: "hfname" is case-insensitive). Every other field is ignored, `from`,
 * `in-reply-to`, `attach` and any other header included, so a link can neither add a header nor attach a file.
 * Repeated `to`, `cc` and `bcc` add up; a repeated `subject` or `body` takes the last. Pure Kotlin, no
 * `android.net.Uri`, and linear in the link's length.
 */
fun parseMailto(raw: String): MailtoResult {
    if (raw.length > MAX_MAILTO_CHARS) return MailtoResult.Refused
    val link = if (raw.startsWith("mailto:", ignoreCase = true)) raw.substring("mailto:".length) else raw
    // A raw `#` starts a fragment, which isn't part of a mail link (RFC 6068 §2 percent-encodes a literal one).
    val noFragment = link.substringBefore('#')
    val path = noFragment.substringBefore('?')
    val query = noFragment.substringAfter('?', "")
    val to = mutableListOf<String>()
    val cc = mutableListOf<String>()
    val bcc = mutableListOf<String>()
    var count = 0

    // Splits at commas before decoding (RFC 6068 §2: "addr-spec" lists are comma-separated); false once over the limit.
    fun addAll(
        target: MutableList<String>,
        list: String,
        decoded: Boolean,
    ): Boolean {
        for (part in list.split(',')) {
            // Split again once decoded (#1341 review): a "%2C" or "%3B" would otherwise pack many addresses into one
            // that the limit counts once and Compose splits into many chips.
            for (piece in (if (decoded) part else percentDecode(part)).split(',', ';')) {
                val address = cleanAddress(piece) ?: continue
                count++
                if (count > MAX_SHARED_RECIPIENTS) return false
                target += address
            }
        }
        return true
    }
    if (!addAll(to, path, decoded = false)) return MailtoResult.Refused
    var subject: String? = null
    var body: String? = null
    if (query.isNotEmpty()) {
        for (pair in query.split('&')) {
            val eq = pair.indexOf('=')
            if (eq < 0) continue
            val value = pair.substring(eq + 1)
            when (percentDecode(pair.substring(0, eq)).lowercase()) {
                "to" -> if (!addAll(to, value, decoded = false)) return MailtoResult.Refused
                "cc" -> if (!addAll(cc, value, decoded = false)) return MailtoResult.Refused
                "bcc" -> if (!addAll(bcc, value, decoded = false)) return MailtoResult.Refused
                // The last wins; decoded only once it's known to be the one kept, so repeats stay linear.
                "subject" -> subject = value
                "body" -> body = value
            }
        }
    }
    val text = cleanBody(body?.let(::percentDecode).orEmpty())
    return MailtoResult.Prefill(
        ComposePrefill(
            to = to.joinToString(", "),
            cc = cc,
            bcc = bcc,
            subject = cleanSubject(subject?.let(::percentDecode).orEmpty()),
            body = text.first,
            textCut = text.second,
            signature = true,
        ),
    )
}

/**
 * The share or mail link [intent] carries (#1341): `SEND` and `SEND_MULTIPLE` with their extras and files, `SENDTO`
 * and `VIEW` with a `mailto:` link. Null for any other intent (the launcher, a widget, a notification). A link and
 * extras together are merged: the addresses of both, and the subject and text from the extras when they're there.
 * A field that can't be read is skipped and the rest still opens.
 */
fun shareRequestOf(intent: Intent?): ShareRequest? {
    intent ?: return null
    val action = intent.action ?: return null
    val sending = action == Intent.ACTION_SEND || action == Intent.ACTION_SEND_MULTIPLE
    val data = readOrNull { intent.data }
    val mailto = data?.scheme?.equals("mailto", ignoreCase = true) == true
    when (action) {
        Intent.ACTION_SEND, Intent.ACTION_SEND_MULTIPLE -> Unit
        Intent.ACTION_SENDTO, Intent.ACTION_VIEW -> if (!mailto) return null
        else -> return null
    }
    val base =
        if (mailto) {
            when (val parsed = parseMailto(wellFormedUtf16(data.toString()))) {
                is MailtoResult.Prefill -> parsed.prefill
                MailtoResult.Refused -> return ShareRequest.Refused
            }
        } else {
            ComposePrefill(to = "", signature = true)
        }
    val to =
        base.to
            .split(',')
            .mapNotNull { cleanAddress(it) }
            .toMutableList()
    val cc = base.cc.toMutableList()
    val bcc = base.bcc.toMutableList()
    to += addressesExtra(intent, Intent.EXTRA_EMAIL)
    cc += addressesExtra(intent, Intent.EXTRA_CC)
    bcc += addressesExtra(intent, Intent.EXTRA_BCC)
    if (to.size + cc.size + bcc.size > MAX_SHARED_RECIPIENTS) return ShareRequest.Refused
    val subject = readOrNull { intent.getCharSequenceExtra(Intent.EXTRA_SUBJECT) }?.toString()
    // A CharSequence's styling is dropped: Compose takes plain text here.
    val text = readOrNull { intent.getCharSequenceExtra(Intent.EXTRA_TEXT) }?.toString()
    val body = text?.let(::cleanBody)
    val noFiles = SharedUris(emptyList(), 0)
    val shared = if (sending) sharedUris(intent, multiple = action == Intent.ACTION_SEND_MULTIPLE) else noFiles
    val files = shared.kept
    return ShareRequest.Open(
        base.copy(
            to = to.joinToString(", "),
            cc = cc,
            bcc = bcc,
            subject = subject?.let(::cleanSubject) ?: base.subject,
            body = body?.first ?: base.body,
            textCut = body?.second ?: base.textCut,
            attachments = files,
            droppedFiles = shared.dropped,
            signature = true,
            filesGranted = files.isNotEmpty() && grantsAll(intent, files),
        ),
    )
}

/**
 * Whether the share granted every one of its [files] (#1341 review): it carries `FLAG_GRANT_READ_URI_PERMISSION` and
 * each link is in its ClipData. The system checks the sender's access only for the intent's data and ClipData, not
 * for `EXTRA_STREAM`, so a sender that set ClipData of its own could otherwise pass the flag with a stream it can't
 * read. `Intent.migrateExtraStreamToClipData` copies every stream into the ClipData for an ordinary sender.
 */
private fun grantsAll(
    intent: Intent,
    files: List<String>,
): Boolean {
    if ((intent.flags and Intent.FLAG_GRANT_READ_URI_PERMISSION) == 0) return false
    val clip = readOrNull { intent.clipData } ?: return false
    val granted = (0 until clip.itemCount).mapNotNullTo(HashSet()) { clip.getItemAt(it).uri?.toString() }
    return files.all(granted::contains)
}

/**
 * The share waiting to be shown when the activity is created (#1341): the new [intent]'s, or the one kept in [saved]
 * across a recreation. Neither when the activity was reopened from Recents, whose intent is the old one again: a
 * share already closed never opens twice.
 */
internal fun shareOnCreate(
    intent: Intent?,
    saved: Bundle?,
): ShareRequest? {
    val fromHistory = intent?.flags?.and(Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) != 0
    if (fromHistory) return null
    if (saved == null) return shareRequestOf(intent)
    return readOrNull { BundleCompat.getSerializable(saved, STATE_SHARE_REQUEST, ComposePrefill::class.java) }
        ?.let(ShareRequest::Open)
}

/** Keeps [prefill], a share not shown yet, in [outState] for [shareOnCreate]. */
internal fun saveShare(
    prefill: ComposePrefill?,
    outState: Bundle,
) {
    if (prefill != null) outState.putSerializable(STATE_SHARE_REQUEST, prefill)
}

/** Counts only, never an address, a subject, a text or a link (AGENTS.md §4.4). */
internal fun ShareRequest.logLine(): String =
    when (this) {
        is ShareRequest.Open -> {
            val p = prefill
            val recipients = splitAddresses(p.to).count { it.isNotBlank() } + p.cc.size + p.bcc.size
            "share read: $recipients recipients, ${p.attachments.size} files"
        }
        ShareRequest.Refused -> "share refused: over the limits"
    }

/**
 * Compose's share to open now (#1341): [share] unless Compose is already open, where the user may be typing. That
 * share waits until it closes, and never replaces what is there.
 */
internal fun shareToOpen(
    share: ComposePrefill?,
    composing: Boolean,
): ComposePrefill? = share.takeUnless { composing }

/** The addresses in a String array extra, or a single String (#1341); anything else gives none. */
private fun addressesExtra(
    intent: Intent,
    key: String,
): List<String> {
    val list =
        readOrNull { intent.getStringArrayExtra(key) }?.toList()
            ?: readOrNull { intent.getStringExtra(key) }?.let(::listOf)
            ?: return emptyList()
    // Each may be "a@example.org, b@example.org" too; a quoted display name keeps its comma (#1341 review).
    return list.filterNotNull().flatMap(::splitAddresses).mapNotNull(::cleanAddress)
}

/**
 * [list] split at each `,` or `;` that isn't inside a quoted display name or `<…>` (RFC 5322 §3.4), so
 * `"Doe, John" <j@example.org>` stays one address. Linear. A last part with a quote or `<` left open is dropped: it
 * isn't an address, and joined into Compose's To it would swallow every address after it (#1341 review).
 */
internal fun splitAddresses(list: String): List<String> {
    val parts = mutableListOf<String>()
    val part = StringBuilder()
    var quoted = false
    var angle = false
    var i = 0
    while (i < list.length) {
        val c = list[i]
        when {
            quoted && c == '\\' && i + 1 < list.length -> {
                part.append(c).append(list[i + 1])
                i++
            }
            c == '"' && !angle -> {
                quoted = !quoted
                part.append(c)
            }
            !quoted && c == '<' -> {
                angle = true
                part.append(c)
            }
            !quoted && c == '>' -> {
                angle = false
                part.append(c)
            }
            !quoted && !angle && (c == ',' || c == ';') -> {
                parts += part.toString()
                part.clear()
            }
            else -> part.append(c)
        }
        i++
    }
    if (!quoted && !angle) parts += part.toString()
    return parts
}

/** The links a share kept, and how many it left out (#1956): over [MAX_SHARED_URI_CHARS], or past the cap. */
internal data class SharedUris(
    val kept: List<String>,
    val dropped: Int,
)

/**
 * The shared file links (#1341): one `EXTRA_STREAM` for `SEND`, a list for `SEND_MULTIPLE`; a wrong type gives none.
 * Keeps the first [MAX_KEPT_SHARED_URIS] of at most [MAX_SHARED_URI_CHARS] each and counts the rest as dropped (#1956).
 * Past the cap it stops reading the links and counts the list's size, so a hostile list of 100,000 is not turned into
 * strings; a null entry in that unread tail counts too, which only a hostile sender sends.
 */
internal fun sharedUris(
    intent: Intent,
    multiple: Boolean,
): SharedUris {
    val uris =
        if (multiple) {
            readOrNull { IntentCompat.getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java) }
                .orEmpty()
        } else {
            listOfNotNull(readOrNull { IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java) })
        }
    val kept = ArrayList<String>()
    var dropped = 0
    for ((i, uri) in uris.withIndex()) {
        val text = uri?.toString() ?: continue
        if (text.length > MAX_SHARED_URI_CHARS) {
            dropped++
            continue
        }
        kept += text
        if (kept.size == MAX_KEPT_SHARED_URIS) {
            dropped += uris.size - (i + 1)
            break
        }
    }
    return SharedUris(kept, dropped)
}

/** [read], or null when it throws: a hostile intent can hold extras that can't be unparcelled. */
private inline fun <T> readOrNull(read: () -> T?): T? =
    try {
        read()
    } catch (_: Exception) {
        null
    }

/** One address: CR, LF and NUL become spaces, never a hidden header (AGENTS.md §4.6); blank or too long, none. */
private fun cleanAddress(raw: String): String? {
    val address = headerSafe(raw).trim()
    return address.takeIf { it.isNotEmpty() && it.length <= MAX_SHARED_ADDRESS }
}

/** The subject: CR, LF and NUL become spaces (AGENTS.md §4.6), cut to [MAX_SHARED_SUBJECT]. */
private fun cleanSubject(raw: String): String = cutAt(headerSafe(raw), MAX_SHARED_SUBJECT)

/** The body as plain text: CRLF and CR become LF, NUL goes; cut to [MAX_SHARED_BODY], and whether it was. */
private fun cleanBody(raw: String): Pair<String, Boolean> {
    val text = wellFormedUtf16(raw).replace("\r\n", "\n").replace('\r', '\n').replace("\u0000", "")
    val cut = cutAt(text, MAX_SHARED_BODY)
    return cut to (cut.length < text.length)
}

private fun headerSafe(raw: String): String =
    wellFormedUtf16(raw)
        .replace('\r', ' ')
        .replace('\n', ' ')
        .replace('\u0000', ' ')

/** [text] cut to at most [max] characters, never between the two halves of a surrogate pair. */
private fun cutAt(
    text: String,
    max: Int,
): String {
    if (text.length <= max) return text
    val end = if (Character.isHighSurrogate(text[max - 1])) max - 1 else max
    return text.substring(0, end)
}

/**
 * [s] with its `%XX` escapes decoded as UTF-8 (RFC 6068 §2, RFC 3986 §2.1). A bad escape (`%`, `%G1`) stays as
 * literal text, and bytes that aren't UTF-8 (`%E2%82` cut off) become U+FFFD; it never throws. `+` stays a plus:
 * mailto has no form encoding.
 */
internal fun percentDecode(s: String): String {
    if (s.indexOf('%') < 0) return s
    val out = ByteArrayOutputStream(s.length)
    var i = 0
    while (i < s.length) {
        val c = s[i]
        if (c == '%' && i + 2 < s.length) {
            val hi = Character.digit(s[i + 1], 16)
            val lo = Character.digit(s[i + 2], 16)
            if (hi >= 0 && lo >= 0) {
                out.write(hi * 16 + lo)
                i += 3
                continue
            }
        }
        // A literal character, as UTF-8; a surrogate pair is taken whole.
        val end = if (Character.isHighSurrogate(c) && i + 1 < s.length) i + 2 else i + 1
        val bytes = s.substring(i, end).toByteArray(Charsets.UTF_8)
        out.write(bytes, 0, bytes.size)
        i = end
    }
    return String(out.toByteArray(), Charsets.UTF_8)
}

/**
 * The share to hold when [next] arrives while [waiting] hasn't opened Compose yet (#1957): [next], marked as having
 * replaced one so the user is told, not silently losing the first share's text and files. With nothing waiting it is
 * [next] as it is. A third share in a row is one note, not two: the flag stays set.
 */
internal fun replaceWaiting(
    waiting: ComposePrefill?,
    next: ComposePrefill,
): ComposePrefill = if (waiting == null) next else next.copy(replacedShare = true)

/** The notes Compose shows over a [share] that has just opened it (#1341, #1957), in the order they are said. */
internal fun shareNotes(
    share: ComposePrefill,
    resources: Resources,
): List<String> =
    listOfNotNull(
        shareTextCutNote(resources).takeIf { share.textCut },
        shareReplacedNote(resources).takeIf { share.replacedShare },
    )

/** The saved-state key of a share not shown yet (#1341). */
private const val STATE_SHARE_REQUEST = "app.mailcrane.state.SHARE_REQUEST"

/** The notice for a share that replaced an earlier one not opened yet (#1957). */
internal fun shareReplacedNote(resources: Resources): String = resources.getString(R.string.share_replaced)

/** The notice for a share's text cut to [MAX_SHARED_BODY] characters (#1341), the limit formatted for the locale. */
internal fun shareTextCutNote(resources: Resources): String =
    resources.getString(R.string.share_text_cut, NumberFormat.getIntegerInstance().format(MAX_SHARED_BODY))
