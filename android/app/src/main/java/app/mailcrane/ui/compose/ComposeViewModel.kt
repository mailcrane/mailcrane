package app.mailcrane.ui.compose

import android.os.SystemClock
import android.util.Log
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import app.mailcrane.contacts.DeviceContacts
import app.mailcrane.contacts.NoDeviceContacts
import app.mailcrane.contacts.RecipientSuggestion
import app.mailcrane.contacts.mergeSuggestions
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.AutocryptRecommendation
import app.mailcrane.core.ComposeAttachment
import app.mailcrane.core.ComposeCore
import app.mailcrane.core.ComposeDraft
import app.mailcrane.core.ComposeIdentity
import app.mailcrane.core.ComposeSecurity
import app.mailcrane.core.CoreLog
import app.mailcrane.core.DraftFailure
import app.mailcrane.core.DraftKind
import app.mailcrane.core.ForwardedFile
import app.mailcrane.core.IdentitySummary
import app.mailcrane.core.Priority
import app.mailcrane.core.QueuedReason
import app.mailcrane.core.RecipientEntry
import app.mailcrane.core.RecipientField
import app.mailcrane.core.RecipientProblem
import app.mailcrane.core.ReplyKind
import app.mailcrane.core.SecurityScheme
import app.mailcrane.core.SendFailure
import app.mailcrane.core.SendResult
import app.mailcrane.debug.DebugTools
import app.mailcrane.debug.NoDebugTools
import app.mailcrane.security.CryptoUi
import app.mailcrane.settings.AppSettings
import app.mailcrane.ui.components.PendingEvents
import app.mailcrane.ui.components.UndoClock
import app.mailcrane.ui.text.visibleName
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import javax.inject.Inject

/** One recipient chip. [text] is what the user typed and goes back to the core unchanged. */
data class RecipientChip(
    val text: String,
    val name: String,
    val email: String,
    val problem: RecipientProblem?,
) {
    val isValid: Boolean get() = problem == null

    /** The name the chip may show: [recipientName]. */
    val shownName: String get() = recipientName(name)

    /** What the chip shows: the [shownName], else the address, else the text as typed. */
    val label: String get() = shownName.ifBlank { email }.ifBlank { text }
}

/** The at sign and its full-width and small look-alikes. */
private const val AT_SIGNS = "@\uFF20\uFE6B"

/**
 * The name a recipient chip or suggestion may show: none when it holds an at sign (#2273), or when nothing in it is
 * visible ([visibleName], #2288). The first reads as an address, as in "ceo@bank.example" <spy@evil.example>; the second,
 * as in "\u200B" <spy@evil.example>, is an empty chip that hides the address. Whether a link, a sender's From (a reply,
 * a suggestion) or a draft chose it, the real address is shown instead.
 */
internal fun recipientName(name: String): String =
    visibleName(name).takeUnless { n -> n.any { it in AT_SIGNS } }.orEmpty()

/** A To, Cc or Bcc field: finished chips and the text still being typed. */
data class RecipientFieldState(
    val chips: List<RecipientChip> = emptyList(),
    val input: String = "",
    /** Whether [input], if finished now, would be at least one valid address. */
    val inputValid: Boolean = false,
) {
    val hasValid: Boolean get() = inputValid || chips.any { it.isValid }
    val isEmpty: Boolean get() = chips.isEmpty() && input.isBlank()

    /** No chip with a problem, and nothing typed that would become one. */
    val allValid: Boolean get() = chips.all { it.isValid } && (input.isBlank() || inputValid)
}

/** Why sending failed. The message stays on screen in every case. */
enum class ComposeError {
    INVALID_RECIPIENTS,
    NO_RECIPIENTS,
    TOO_MANY_RECIPIENTS,
    TOO_LARGE,
    ACCOUNT_NOT_FOUND,
    INVALID_SENDER,

    /** The From address is no identity of the account, so the core won't send from it (#1661). */
    SENDER_NOT_IDENTITY,

    /** Signing was asked for From, an identity alias with no OpenPGP key of its own (#1661, #1677). */
    NO_KEY_FOR_ALIAS,

    /** Signing or encrypting was asked for, but the account has no key of its own on this device (#529). */
    NO_OWN_KEY,

    /** The account's own key couldn't be unlocked to sign or encrypt (#529): the screen lock, say. */
    KEY_UNAVAILABLE,

    /** Send waited for the recipients' encryption advice (#529), which didn't come: nothing was sent. */
    KEYS_NOT_CHECKED,
    MISSING_CREDENTIALS,

    /** The account is kept on this device only and has no mail server to send through (#1493). */
    NO_SERVER,

    /** The account's sign-in is no longer accepted: sign in again (#663, #766). */
    SIGN_IN_AGAIN,

    /** The server wants an app password for sending (#766). */
    APP_PASSWORD_REQUIRED,
    STORAGE,
    CANNOT_CONNECT,
    TLS,
    STARTTLS_NOT_OFFERED,
    AUTH,
    TIMEOUT,
    ALL_REJECTED,
    REFUSED_TEMPORARY,
    REFUSED_PERMANENT,
    UNEXPECTED,

    /** The message being replied to couldn't be loaded; the screen is empty but usable. */
    REPLY_UNAVAILABLE,

    /** The draft couldn't be opened. */
    DRAFT_UNAVAILABLE,
}

/**
 * How a send that didn't fail closes compose: sent, or queued and why (#2928). Only a locked secret store gets
 * its own result; every other queued send is the usual "back online" one.
 */
internal fun SendResult.toComposeResult(): ComposeResult =
    when {
        !queued -> ComposeResult.Sent(rejected)
        queuedReason == QueuedReason.SECRETS_UNAVAILABLE -> ComposeResult.QueuedLocked
        else -> ComposeResult.Queued
    }

/** How the screen ended. */
sealed interface ComposeResult {
    /** Sent; [rejected] lists addresses the server refused while accepting the rest. */
    data class Sent(
        val rejected: List<String>,
    ) : ComposeResult

    /** Closed with nothing typed, or after the user confirmed discarding. */
    data object Closed : ComposeResult

    /** Closed with the message kept as a draft. */
    data object SavedDraft : ComposeResult

    /**
     * Closed by a second Back while shared or picked files were still read (#2041): they were not added. [draftSaved]
     * says whether the rest of the message was kept as a draft.
     */
    data class LeftWithoutFiles(
        val draftSaved: Boolean,
    ) : ComposeResult

    /** Not sent yet: in the outbox, sent when the network or server is back. */
    data object Queued : ComposeResult

    /**
     * Not sent yet because secure storage couldn't be read just then (#2928): in the outbox, which tries again
     * by itself, so the notice doesn't say "back online".
     */
    data object QueuedLocked : ComposeResult

    /** Scheduled to go out at [sendAt] (Unix seconds). */
    data class Scheduled(
        val sendAt: Long,
    ) : ComposeResult

    /** Waiting [seconds] before it goes out, so it can still be taken back (undo send). */
    data class Undoable(
        val outboxId: Long,
        val seconds: Int,
        /** When it was queued, on [UndoClock]: the wait is counted from here (#679 review). */
        val sentAt: Long,
    ) : ComposeResult
}

/**
 * Encryption was asked for, but [addresses] have no key (#529): the screen asks whether to send it unencrypted to
 * everyone. [sendAt] is the time a scheduled send was for (Unix seconds), null for a send now. Screen state only.
 */
data class MissingKeysPrompt(
    val addresses: List<String>,
    val sendAt: Long? = null,
)

/**
 * The text mentions a file and none is attached (#3019): the screen asks "Forgot the attachment?". [sendAt] is the
 * time a scheduled send was for (Unix seconds), null for a send now. Screen state only.
 */
data class ForgotAttachmentPrompt(
    val sendAt: Long? = null,
)

/**
 * What the Autocrypt recommendation is read for (#529): a new one is read whenever this changes. [round] goes up when
 * a new message starts, so its advice is read again even for the same recipients.
 */
data class KeyQuery(
    val accountId: Long?,
    val addresses: List<String>,
    val replyToEncrypted: Boolean,
    val scheme: SecurityScheme?,
    val round: Int,
)

/** What the outside note was checked for (#3020): the From account and the To and Cc chips. */
internal data class OutsideQuery(
    val accountId: Long?,
    val to: List<String>,
    val cc: List<String>,
)

internal fun ComposeUiState.outsideQuery() =
    OutsideQuery(
        accountId = fromAccountId,
        to = to.chips.filter { it.isValid }.map { it.text },
        cc = cc.chips.filter { it.isValid }.map { it.text },
    )

internal fun ComposeUiState.keyQuery() =
    KeyQuery(fromAccountId, keyAddresses, originalEncrypted, securityScheme, adviceRound)

/** A one-off notice for the compose screen to show (#1959). */
enum class ComposeNotice {
    /** Closing waits for shared or picked files still being read: the draft is saved with them once they're in. */
    CLOSE_AFTER_FILES,
}

/**
 * A message's recipients, subject, body, formatting and files as last set from outside the fields (#1986): by a reply
 * or forward, a reopened draft, a link, share or unsubscribe prefill, or a signature. Recipients are each field's chips
 * and unfinished input; the Bcc leaves out the identity's own entries (#1680). Screen state only.
 */
data class FilledContent(
    val to: List<String> = emptyList(),
    val cc: List<String> = emptyList(),
    val bcc: List<String> = emptyList(),
    val subject: String = "",
    val body: String = "",
    val attachments: List<ComposeAttachment> = emptyList(),
    val forwardExcluded: List<UInt> = emptyList(),
    val bodyStyles: List<CharStyle> = emptyList(),
    val plainTextOnly: Boolean = false,
    /** The priority it was filled with (#264): picking another is the user's change, as formatting is. */
    val priority: Priority = Priority.NORMAL,
    /** Whether it was filled asking for a read receipt (#264): turning it on or off is the user's change too. */
    val requestReadReceipt: Boolean = false,
    /** Whether it was filled signed (#529): the user turning it on or off is a change, as the priority is. */
    val sign: Boolean = false,
    /** Whether it was filled, or the recommendation set it, encrypted (#529): the user's switch is a change. */
    val encrypt: Boolean = false,
)

/**
 * [styles] fitted to [body], or none when all are plain (#1986 review): typing a letter in and out leaves a plain style
 * per character where there was no list, which is no change.
 */
private fun formattingOf(
    body: String,
    styles: List<CharStyle>,
): List<CharStyle> = fitStyles(body, styles).takeIf { fitted -> fitted.any { it != PLAIN_STYLE } }.orEmpty()

/**
 * Who a message is from (#1986 review): its account, identity and the identity's own Bcc entries still in the Bcc
 * field. A reopened draft compares it with what it was opened with, so a From switch (#1254) or an identity Bcc taken
 * out is saved; on a new message or reply, a From switch alone is no edit. Screen state only.
 */
data class FilledSender(
    val accountId: Long? = null,
    val identity: ComposeIdentity? = null,
    val identityBcc: Set<String> = emptySet(),
)

/** Everything the compose screen shows. Holds all typed content, so nothing is lost on errors. */
data class ComposeUiState(
    val accounts: List<AccountSummary> = emptyList(),
    val fromAccountId: Long? = null,
    val to: RecipientFieldState = RecipientFieldState(),
    val cc: RecipientFieldState = RecipientFieldState(),
    val bcc: RecipientFieldState = RecipientFieldState(),
    val showCcBcc: Boolean = false,
    val subject: String = "",
    /**
     * Counts changes to [subject] from outside the subject field (prefill, draft, reply, reset), never the
     * field's own typing (#429): the field takes [subject] over its own text only when this moves. An edit typed
     * against an older revision also moves it, so the field takes the current subject back.
     */
    val subjectRevision: Long = 0,
    val body: String = "",
    /**
     * Where the cursor goes when [body] is loaded into an empty field: the end for a saved draft
     * the user is coming back to, the start otherwise (a new message, reply or forward) (#419).
     */
    val bodyCursorAtEnd: Boolean = false,
    /**
     * Counts the changes to [body] that came from outside the body field (reply, draft, signature, From swap,
     * list toggle, reset), never the field's own typing (#419). The field takes [body] over its own text only
     * when this has moved, so its own edits coming back late can't be mistaken for an outside change.
     */
    val bodyRevision: Long = 0,
    /**
     * Where the field's cursor goes with this [bodyRevision], when the view model knows better than the field:
     * right after a late keystroke it moved onto newer text (#419). Null for every other change.
     */
    val bodyCursor: Int? = null,
    /**
     * A saved draft or a reply's quote is still loading (#435). The whole form is read-only until it lands or
     * fails (the load overwrites recipients, From, subject and body), Send waits, and autosave pauses.
     */
    val loadingContent: Boolean = false,
    val sending: Boolean = false,
    val error: ComposeError? = null,
    /** Addresses named in [error], for "all recipients were refused". */
    val errorAddresses: List<String> = emptyList(),
    val confirmingDiscard: Boolean = false,
    val result: ComposeResult? = null,
    /** For a reply: the Message-ID replied to, sent as `In-Reply-To`. */
    val inReplyTo: String? = null,
    /** For a reply: the thread's Message-IDs, sent as `References`. */
    val references: List<String> = emptyList(),
    /** The priority to send it with (#264); kept with a saved draft and through Undo send (#949). */
    val priority: Priority = Priority.NORMAL,
    /**
     * Ask for a read receipt (#264, RFC 8098): adds `Disposition-Notification-To` with the From address. Kept with a
     * saved draft and through Undo send, as the priority is; never carried into a reply or forward.
     */
    val requestReadReceipt: Boolean = false,
    /** The reply this screen was filled for, so rotation doesn't fill it again. */
    val prefilledFor: ReplyRequest? = null,
    /** The signature put into [body], so a change of From can swap it if it wasn't edited. */
    val signature: String? = null,
    /** Whether the signature was added already (once per message, not again on rotation). */
    val signatureAdded: Boolean = false,
    /** The saved draft this message is, once saved or opened. */
    val draftId: Long? = null,
    /** The draft request this screen was filled for, so rotation doesn't fill it again. */
    val openedDraft: DraftRequest? = null,
    /** Suggested recipients for what is being typed in [suggestionsFor] (M2-08). */
    val suggestions: List<RecipientSuggestion> = emptyList(),
    val suggestionsFor: RecipientField? = null,
    /** Ask once whether to suggest from the device's contacts. */
    val askContacts: Boolean = false,
    /** The fields this screen was filled with, so rotation doesn't fill them again. */
    val prefilledWith: ComposePrefill? = null,
    /** Files to attach (M2-04). */
    val attachments: List<ComposeAttachment> = emptyList(),
    /** A forward: the original message, whose attachments go along. */
    val forwardAttachmentsOf: Long? = null,
    /** The original's files the user removed (#1349), by [ForwardedFile.position]. Kept with a saved draft. */
    val forwardExcluded: List<UInt> = emptyList(),
    /**
     * The original's files as the core lists them (#1349), minus any the user attached again; null while that
     * isn't known (no forward, its body not downloaded, or not read yet). Screen state only.
     */
    val forwardedFiles: List<ForwardedFile>? = null,
    /**
     * The files of the last pick that weren't attached, and why (#1315), or null. Shown until dismissed or the next
     * pick. Screen state only: never saved with a draft, Undo send or the outbox.
     */
    val attachNotice: List<RefusedFile>? = null,
    /**
     * How many of a share's links were left out before Compose (#1956), told in the attach notice with
     * [attachNotice]; cleared with it. Screen state only: never saved with a draft, Undo send or the outbox.
     */
    val attachDropped: Int = 0,
    /**
     * Files another app shared (#1341), as links, still to be read in by the screen; null once read. Set once per
     * prefill, so a rotation never reads them again. Screen state only.
     */
    val sharedFiles: List<String>? = null,
    /** The share that gave [sharedFiles] granted access to them (#1341 review): see [ComposePrefill.filesGranted]. */
    val sharedFilesGranted: Boolean = false,
    /**
     * Files picked with Attach (#1960), as links, still to be read in by the screen; null once read. Screen state
     * only, like [sharedFiles]: never saved with a draft, Undo send or the outbox.
     */
    val pickedFiles: List<String>? = null,
    /**
     * Closing waits for [sharedFiles] and [pickedFiles] (#1341 review, #1960): the person closed while they were
     * read, so the draft is saved with them once they are, rather than without them.
     */
    val closeWhenRead: Boolean = false,
    /**
     * A second Back left [sharedFiles] and [pickedFiles] out (#2041): they were dropped while its close runs, and the
     * close says the files were not added. A save that fails puts them back to be read (#2873 self-review).
     */
    val filesLeftOut: Boolean = false,
    /** Bold, italic and links of [body], one per character (M2-09). */
    val bodyStyles: List<CharStyle> = emptyList(),
    /** Send plain text only, even with formatting. Replies start this way. */
    val plainTextOnly: Boolean = false,
    /**
     * The JMAP identity to send as (#1661), of [fromAccountId]; null sends from the account's address. Kept with a
     * saved draft and through Undo send.
     */
    val identity: ComposeIdentity? = null,
    /** Each JMAP account's identities as last stored (#1661), for the From picker; IMAP accounts have none. */
    val identities: Map<Long, List<IdentitySummary>> = emptyMap(),
    /**
     * The identity a reply or draft started with, of [matchedAccountId] (#1661): when it is an address under a
     * wildcard, the picker keeps offering it after a switch away.
     */
    val matchedAddress: ComposeIdentity? = null,
    val matchedAccountId: Long? = null,
    /** The Bcc entries the chosen identity put in the Bcc field (#1661), by [bccKey]: a switch takes only these out. */
    val identityBcc: Set<String> = emptySet(),
    /** The content as last set from outside (#1986): what [edited] compares with. */
    val filled: FilledContent = FilledContent(),
    /** A save in this opening wrote [draftId] (#1986): closing with the edits undone puts it back as it was. */
    val draftWritten: Boolean = false,
    /** Who the message was from when [filled] was set (#1986 review): what [senderChanged] compares with. */
    val filledSender: FilledSender = FilledSender(),
    /** A send of it failed (#1986 review): it is kept as a draft like an edited one, so nothing is lost. */
    val sendFailed: Boolean = false,
    /** The user took one of the identity's own Bcc chips out since [filled] was set (#2002 review). */
    val identityBccRemoved: Boolean = false,
    /** Sign it with the account's own key (#529, behind the crypto flag); kept with a saved draft. */
    val sign: Boolean = false,
    /** Encrypt it to every recipient and the sender (#529, behind the crypto flag); kept with a saved draft. */
    val encrypt: Boolean = false,
    /**
     * The scheme a reply or a reopened draft came with (#529): kept, so a reply to S/MIME mail stays S/MIME. Null for a
     * new message, which the core sends as OpenPGP.
     */
    val securityScheme: SecurityScheme? = null,
    /** The Autocrypt recommendation for all the recipients together (#529); null with none, or none read. */
    val encryptionAdvice: AutocryptRecommendation? = null,
    /** Each valid recipient's own recommendation (#529), by lower-case address, for its chip. */
    val recipientKeys: Map<String, AutocryptRecommendation> = emptyMap(),
    /** What [encryptionAdvice] was read for (#529); null before any read. Send waits until it is [keyQuery]. */
    val adviceFor: KeyQuery? = null,
    /** What the advice couldn't be read for (#529 review): Send then sends nothing and says so, and reads it again. */
    val adviceFailedFor: KeyQuery? = null,
    /** Goes up when a new message starts (#529 review): its advice is read again, even for the same recipients. */
    val adviceRound: Int = 0,
    /** Send or Schedule waits for the recipients' encryption advice (#529): neither can be tapped meanwhile. */
    val checkingKeys: Boolean = false,
    /** Send or Schedule waits for the core's "Forgot the attachment?" check (#3019): neither can be tapped meanwhile. */
    val checkingAttachment: Boolean = false,
    /** A reply to an encrypted message (#529): starts encrypted, and turning that off asks first. */
    val replyToEncrypted: Boolean = false,
    /**
     * The core said the original was encrypted (#529): a new reply or forward, not a reopened draft, which is only
     * taken as one ([replyToEncrypted]). Only this goes into the recommendation and says so in the question.
     */
    val originalEncrypted: Boolean = false,
    /**
     * Encryption was set by the user or a reopened draft (#529): the recommendation no longer turns it on or off. A
     * reply to encrypted mail counts as chosen too.
     */
    val encryptChosen: Boolean = false,
    /** A send stopped for recipients with no key (#529): the screen asks whether to send it unencrypted. */
    val missingKeys: MissingKeysPrompt? = null,
    /** A send stopped because the text mentions a file and none is attached (#3019): the screen asks about it. */
    val forgotAttachment: ForgotAttachmentPrompt? = null,
    /** Asking whether to turn encryption off on a reply to encrypted mail (#529, amendment 6). */
    val confirmingPlainReply: Boolean = false,
    /**
     * The To and Cc recipients outside the From account's own domains (#3020), in the order written, for the note
     * under the fields and the chips' tint. Empty when the note is off for the account or it has no own domains.
     */
    val outsideRecipients: List<String> = emptyList(),
    /** The own domains [outsideRecipients] was checked against, as the note names them (#3020). */
    val outsideOf: List<String> = emptyList(),
) {
    /** [outsideRecipients] in lower case, to mark each chip (#3020). */
    val outsideSet: Set<String> get() = outsideRecipients.mapTo(HashSet()) { it.lowercase() }

    fun field(which: RecipientField) =
        when (which) {
            RecipientField.TO -> to
            RecipientField.CC -> cc
            RecipientField.BCC -> bcc
        }

    val hasValidRecipient: Boolean get() = to.hasValid || cc.hasValid || bcc.hasValid

    /** The forwarded files that go along (#1349): those listed that the user didn't remove. */
    val keptForwarded: List<ForwardedFile>
        get() = forwardedFiles.orEmpty().filter { it.position !in forwardExcluded }

    // Off while shared or picked files are still being read (#1341 review, #1960): sent then, the message would go
    // without them.
    val canSend: Boolean
        get() =
            !sending &&
                !checkingKeys &&
                !checkingAttachment &&
                !loadingContent &&
                !readsPending &&
                fromAccountId != null &&
                !fromHasNoServer &&
                hasValidRecipient

    /** The accounts the From picker offers: those with a server to send through (#1493). */
    val sendableAccounts: List<AccountSummary> get() = accounts.filter { it.canSend }

    /**
     * From is an account kept on this device only (#289), as in a reply to one of its messages: Send is off
     * and the screen says why, rather than moving the message to another account silently (#1493).
     */
    val fromHasNoServer: Boolean get() = accounts.any { it.id == fromAccountId && !it.canSend }

    /** Anything in any field, or files (#1986 keeps this rule as "not empty"): an emptied draft is deleted. */
    val hasContent: Boolean
        // A draft with only a file is kept too (#1554 review).
        get() = hasText || attachments.isNotEmpty() || !sharedFiles.isNullOrEmpty() || !pickedFiles.isNullOrEmpty()

    /** Shared or picked files are still being read (#1960): Send waits, and so does closing. */
    val readsPending: Boolean get() = sharedFiles != null || pickedFiles != null

    /** How many shared and picked files are still being read in, for the row that says so (#1959). */
    val filesBeingRead: Int get() = sharedFiles.orEmpty().size + pickedFiles.orEmpty().size

    /** The content now, in [FilledContent]'s terms (#1986). */
    val content: FilledContent
        get() =
            FilledContent(
                to = entries(to.chips, to.input),
                cc = entries(cc.chips, cc.input),
                bcc = entries(bcc.chips.filter { bccKey(it) !in identityBcc }, bcc.input),
                subject = subject,
                body = body,
                attachments = attachments,
                forwardExcluded = forwardExcluded,
                bodyStyles = formattingOf(body, bodyStyles),
                plainTextOnly = plainTextOnly,
                priority = priority,
                requestReadReceipt = requestReadReceipt,
                sign = sign,
                encrypt = encrypt,
            )

    /** The valid recipients whose own recommendation says they have no key (#529), in the order shown. */
    val recipientsWithoutKey: List<String>
        get() =
            keyAddresses.filter { recipientKeys[it] == AutocryptRecommendation.DISABLE }

    /** The valid chips' addresses (#529), lower case, each once: what the recommendation is asked for. */
    val keyAddresses: List<String>
        get() =
            (to.chips + cc.chips + bcc.chips)
                .filter { it.isValid && it.email.isNotBlank() }
                .map { it.email.lowercase() }
                .distinct()

    /**
     * The security to send or save (#529): null with the crypto flag off or nothing chosen, as before. Encryption the
     * user chose is kept, off as off (#529 review), so a reopened draft doesn't take the recommendation's. A send the
     * user confirmed after missing keys has [allowUnencrypted].
     */
    fun security(allowUnencrypted: Boolean = false): ComposeSecurity? =
        if (CryptoUi.enabled && (sign || encrypt || encryptChosen)) {
            ComposeSecurity(sign, encrypt, allowUnencrypted && encrypt, securityScheme)
        } else {
            null
        }

    /** Who the message is from now, in [FilledSender]'s terms (#1986 review). */
    val sender: FilledSender get() = FilledSender(fromAccountId, identity, identityBcc)

    /** From, the identity, or the identity's Bcc entries changed since [filledSender] was set (#1986 review). */
    val senderChanged: Boolean get() = sender != filledSender

    /**
     * The user changed something (#1986): content filled in from outside (a reply's quote, a signature, a link's
     * fields) isn't typed. Any change counts, a removed chip (the identity's own Bcc too, #2002 review) or a typed space.
     * Shared files always count: the user brought them, and the sending app may not keep them (#1554).
     */
    val edited: Boolean
        // Files a second Back left out count as the share's still (#2873 self-review): the text that came with them
        // is kept, as [ComposeViewModel.finishLeft] keeps it.
        get() = !sharedFiles.isNullOrEmpty() || filesLeftOut || identityBccRemoved || content != filled

    /**
     * A save would keep something (#1986): an edit, a message whose send failed, or a reopened draft whose sender
     * changed (#1254) or that a save in this opening changed, to put back now that the edits are undone.
     */
    val worthSaving: Boolean
        get() = hasContent && (edited || sendFailed || openedDraft != null && (draftWritten || senderChanged))

    /**
     * Not [worthSaving], its draft goes (#1986): emptied in this opening, or a draft this opening made of edits since
     * undone. An untouched reopened draft stays as it was, even one with nothing in it (#2002 review); a blank one a
     * save changed goes, rather than keep the undone edit.
     */
    val dropsDraft: Boolean
        get() = if (openedDraft != null) !hasContent && (edited || draftWritten) else !hasContent || draftWritten

    private fun entries(
        chips: List<RecipientChip>,
        input: String,
    ) = chips.map { it.text } + listOf(input).filter { it.isNotEmpty() }

    // The identity's own Bcc entries aren't typed content (#1680 review): a new message with only them is empty.
    private val hasText: Boolean
        get() =
            !to.isEmpty ||
                !cc.isEmpty ||
                bcc.input.isNotBlank() ||
                bcc.chips.any { bccKey(it) !in identityBcc } ||
                subject.isNotBlank() ||
                body.isNotBlank()

    /** The From picker's lines (#1661): each account that can send, or each of its identities, grouped by account. */
    val fromChoices: List<FromChoice>
        get() =
            if (matchedAddress != null) {
                fromChoicesOf(sendableAccounts, identities, matchedAccountId, matchedAddress)
            } else {
                fromChoicesOf(sendableAccounts, identities, fromAccountId, identity)
            }

    /** The line for what From is now. */
    val selectedFrom: FromChoice?
        get() = selectedFromOf(fromChoices, accounts, fromAccountId, identity)

    /** The From picker is hidden when there is only one choice to send from (#1661), and From is it. */
    val showFromPicker: Boolean
        get() = fromChoices.size > 1 || (fromHasNoServer && sendableAccounts.isNotEmpty())
}

@HiltViewModel
class ComposeViewModel
    @Inject
    constructor(
        private val core: ComposeCore,
        private val settings: AppSettings,
        private val deviceContacts: DeviceContacts = NoDeviceContacts,
        private val clock: UndoClock = UndoClock { SystemClock.elapsedRealtime() },
        private val debugTools: DebugTools = NoDebugTools,
        private val leftResults: ComposeLeftResults = ComposeLeftResults(),
    ) : ViewModel() {
        private var suggesting: Job? = null

        /** The latest read of a forward's files (#1349); a newer one replaces it. */
        private var forwardedJob: Job? = null

        /**
         * The original and the user's own files the shown [ComposeUiState.forwardedFiles] were read for (#1349
         * review): a failed read keeps that list only for the same ones.
         */
        private var forwardedReadFor: Pair<Long, List<ComposeAttachment>>? = null
        private val _state = MutableStateFlow(ComposeUiState())
        val state: StateFlow<ComposeUiState> = _state.asStateFlow()

        /** One-off notices for the screen (#1959): one per close pressed while files are still read. */
        val notices = PendingEvents<ComposeNotice>()

        /**
         * The body as each recent revision left it, newest last, for edits the field typed against an older
         * revision (#419). Only the last few: the field catches up within a frame or two. Like [_state], only
         * touched on the main thread: the `_state.update` blocks that change it never run concurrently.
         */
        private val bodyByRevision = ArrayDeque<Pair<Long, String>>()

        private fun rememberBody(
            revision: Long,
            body: String,
        ) {
            bodyByRevision.removeAll { it.first == revision }
            bodyByRevision.addLast(revision to body)
            while (bodyByRevision.size > KEPT_REVISIONS) bodyByRevision.removeFirst()
        }

        /** An outside change to the body: a new revision, which the field takes over its own text. */
        private fun ComposeUiState.withOutsideBody(
            newBody: String,
            cursorAtEnd: Boolean = false,
        ): ComposeUiState {
            rememberBody(bodyRevision, body)
            return copy(
                body = newBody,
                bodyRevision = bodyRevision + 1,
                bodyCursorAtEnd = cursorAtEnd,
                bodyCursor = null,
            )
        }

        /** [FilledContent] with its body set to [next], the styles following the text like the body's own. */
        private fun FilledContent.restyled(next: String) =
            copy(body = next, bodyStyles = formattingOf(next, restyle(body, next, bodyStyles)))

        /** Takes the content now as what was filled in from outside (#1986), in the same update that set it. */
        private fun ComposeUiState.filledFromOutside() =
            copy(filled = content, filledSender = sender, identityBccRemoved = false)

        /** The [start] session of the message on screen, and of the last one closed by [reset] (#1981). */
        private var startedSession: Long? = null
        private var closedSession: Long? = null

        /**
         * Moved on by each account list read and by [reset]: only the newest read is applied, and none read for the
         * message closed, which would pick the next one's sender.
         */
        private var startGeneration = 0L

        /**
         * Moved on only when the message on screen ends ([reset], which [finishLeft] calls too), never by a rotation's
         * [start] (#1998 review): a send or discard still running checks it to know its message is gone.
         */
        private var messageGeneration = 0L

        /**
         * Opens the screen for [accountId]. Keeps what is already typed (e.g. after rotation) and only
         * picks the sender if none is picked yet. [session] names one opening of the screen: a start for the
         * session [reset] closed does nothing (null: not tracked).
         */
        fun start(
            accountId: Long,
            reply: ReplyRequest? = null,
            draft: DraftRequest? = null,
            prefill: ComposePrefill? = null,
            session: Long? = null,
        ) {
            // A screen still fading out after its message closed may start it again as its arguments clear (#1981):
            // that would pick a sender, and a signature, for the next message before it is opened.
            // The screen of a message [screenGone] ended came back (a home kept behind Add account, #2853
            // self-review): it closes, as its message is over, rather than showing a blank Compose with no sender.
            if (session != null && session == goneSession) {
                goneSession = null
                _state.update { it.copy(result = ComposeResult.Closed) }
                return
            }
            if (session != null && session == closedSession) return
            // The screen of the message on screen left without closing it (#1989): an account switch, the app lock or
            // a store re-open dropped it, so reset() never ran. That message is kept as a draft of its own account,
            // and this one starts clean. A rotation starts the same session again, and keeps it.
            val left = startedSession
            if (session != null && left != null && left != closedSession && session != left) finishLeft()
            startedSession = session
            // A reply, a share or a draft started over a message still in the state, with no session to tell them
            // apart (#2000): that message is kept as a draft and the new one starts from a fresh state, so it
            // inherits none of its files, priority or styles. The same arguments again (a rotation) keep it.
            if (session == null) {
                val now = _state.value
                val restarts =
                    when {
                        prefill != null -> now.prefilledWith != prefill
                        draft != null -> now.openedDraft != draft
                        reply != null -> now.prefilledFor != reply
                        else -> false
                    }
                // Only a message that is there: a first start has nothing to end.
                val holds =
                    now.hasContent ||
                        now.draftId != null ||
                        now.openedDraft != null ||
                        now.prefilledFor != null ||
                        now.prefilledWith != null
                if (restarts && holds) finishLeft()
            }
            // A prefill may name its own account (#1785): an unsubscribe email starts From the message's account.
            val startFrom = prefill?.accountId?.takeIf { draft == null } ?: accountId
            _state.update { if (it.fromAccountId == null) it.copy(fromAccountId = startFrom) else it }
            if (prefill != null && _state.value.prefilledWith != prefill) {
                // A save of an earlier message still running must not give it its draftId back (#1989).
                endSaves().forEach(core::uploadDraftsSoon)
                dropAttachmentCheck()
                _state.update {
                    it
                        .withOutsideBody(prefill.body)
                        .copy(
                            prefilledWith = prefill,
                            // A new message (#1989): it never saves into, or answers as, another message's draft.
                            draftId = null,
                            openedDraft = null,
                            inReplyTo = null,
                            references = emptyList(),
                            // A link, share or intent chose these names, not the user (#2273): its chips are the
                            // address that gets the mail, never a name such as "ceo@bank.example <spy@evil.example>".
                            to = chipsOf(listOf(prefill.to).filter(String::isNotBlank), addressOnly = true),
                            cc = chipsOf(prefill.cc, addressOnly = true),
                            bcc = chipsOf(prefill.bcc, addressOnly = true),
                            // A Cc or Bcc from a share or a link is always shown (#1341): nothing goes out unseen.
                            showCcBcc = it.showCcBcc || prefill.cc.isNotEmpty() || prefill.bcc.isNotEmpty(),
                            subject = prefill.subject,
                            subjectRevision = it.subjectRevision + 1,
                            // Never the priority or receipt request of a message picked before (#264).
                            priority = Priority.NORMAL,
                            requestReadReceipt = false,
                            // Nor its signing or encryption (#529): the recommendation sets this one's.
                            sign = false,
                            encrypt = false,
                            securityScheme = null,
                            replyToEncrypted = false,
                            originalEncrypted = false,
                            encryptChosen = false,
                            // Its advice follows its recipients, read again as they change; the questions of the
                            // last message go (#529 review): a "Send unencrypted" left open would send this one.
                            missingKeys = null,
                            forgotAttachment = null,
                            confirmingPlainReply = false,
                            // Nor the last message's advice (#529 review): this one's is read again, same recipients
                            // or not.
                            encryptionAdvice = null,
                            recipientKeys = emptyMap(),
                            adviceFor = null,
                            adviceFailedFor = null,
                            adviceRound = it.adviceRound + 1,
                            checkingKeys = false,
                            checkingAttachment = false,
                            // No signature in a message to a machine; a share or a mail link gets one (#1341), below.
                            signatureAdded = !prefill.signature,
                            sharedFiles = prefill.attachments.ifEmpty { null },
                            sharedFilesGranted = prefill.filesGranted,
                            attachDropped = prefill.droppedFiles,
                        ).filledFromOutside()
                }
            }
            if (draft != null) {
                if (_state.value.openedDraft != draft) openDraft(draft)
            } else if (prefill?.signature == true) {
                // A share or a mail link (#1341): a new message to a person, with the default identity's signature.
                if (!_state.value.signatureAdded) addSignature(startFrom, pickDefault = true)
            } else if (prefill != null) {
                // Starts as the default identity too, like any new message, but with no signature (#1680 review).
                if (_state.value.identity == null) pickDefaultIdentity(startFrom)
            } else {
                if (reply != null && _state.value.prefilledFor != reply) prefill(reply)
                if (reply == null && !_state.value.signatureAdded) {
                    // A new message starts as the account's default identity, with its signature (#1661).
                    addSignature(accountId, pickDefault = true)
                }
            }
            // Each read gets its own number, so only the newest one is applied (#1983 review): an older list
            // coming back last, from before an account was removed, would put it back in the picker.
            val generation = ++startGeneration
            viewModelScope.launch {
                val accounts =
                    try {
                        core.listAccounts()
                    } catch (e: CancellationException) {
                        throw e
                    } catch (e: Exception) {
                        // Only hides the From picker (#792): the draft keeps its account.
                        emptyList()
                    }
                // Superseded, or arrived after the message closed (#1981 self-review): its fallback would be the
                // next one's From.
                if (generation != startGeneration) return@launch
                val before = _state.value.fromAccountId
                // A reply, forward or draft keeps its own account even if it can't send: it says why, and the
                // picker offers the others, rather than moving it silently (a forward's attachments and the
                // signature belong to that account) (#1493).
                val ownAccount = reply != null || draft != null
                _state.update { s ->
                    // Keep the picked account if it still exists and can send (or is the message's own);
                    // otherwise fall back to the first that can send, else to the first one (#1493).
                    val from =
                        s.fromAccountId?.takeIf { id ->
                            accounts.isEmpty() || accounts.any { it.id == id && (it.canSend || ownAccount) }
                        }
                    val fallback =
                        accounts.firstOrNull { it.canSend }?.id
                            ?: s.fromAccountId?.takeIf { id -> accounts.any { it.id == id } }
                            ?: accounts.firstOrNull()?.id
                    val next = from ?: fallback
                    // Another account's identity can't stay (#1661).
                    val kept = if (next != s.fromAccountId) s.withIdentity(next, null) else s
                    kept.copy(accounts = accounts, fromAccountId = next)
                }
                // A fallback is a change of From too (#449 review): the fallback account's signature goes in
                // through the same latest-wins lookup, and the removed account's late result is dropped. A draft
                // or reply still loading sets From itself. Decided before the identities are read below, so a From
                // picked or loaded during that read isn't taken for a fallback and reset (#1680 review).
                val now = _state.value
                val fellBack = now.fromAccountId
                if (fellBack != null && fellBack != before && now.signatureAdded && !now.loadingContent) {
                    // A prefill (a message to a machine) still gets no signature, only the default identity; as
                    // above, a prefill is any message with one that isn't a draft.
                    if (prefill != null && draft == null && !prefill.signature) {
                        pickDefaultIdentity(fellBack)
                    } else {
                        lookUpSignature(fellBack, pickDefault = true)
                    }
                }
                // Each account's identities for the picker, read again each time the screen opens, so one added,
                // renamed or removed on the server since shows (#1661).
                accounts.forEach { identitiesOf(it.id, refresh = true) }
            }
        }

        /**
         * [accountId]'s identities (#1661), read from the core once and kept in the state for the picker; with
         * [refresh], read again. A read that fails keeps the last list read and isn't kept itself, so the next one
         * tries again (#1680 review); with none read yet, the message is sent from the account's address.
         */
        private suspend fun identitiesOf(
            accountId: Long,
            refresh: Boolean = false,
        ): List<IdentitySummary> {
            val known = _state.value.identities[accountId]
            if (!refresh && known != null) return known
            val list =
                try {
                    core.listIdentities(accountId)
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    runCatching { Log.w(CoreLog.TAG, "compose: no identities for account $accountId") }
                    return known.orEmpty()
                }
            _state.update { it.copy(identities = it.identities + (accountId to list)) }
            return list
        }

        /** The identity a new message from [accountId] starts with (#1661); null when it can't be read. */
        private suspend fun defaultIdentityOf(accountId: Long): ComposeIdentity? =
            try {
                core.defaultIdentity(accountId)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                runCatching { Log.w(CoreLog.TAG, "compose: no default identity for account $accountId") }
                null
            }

        /**
         * This state with [next] as the identity of [accountId] (#1661): the Bcc entries the old identity added
         * leave the Bcc field and the new one's are shown there, so no copy goes out unseen. The caller sets From.
         */
        private fun ComposeUiState.withIdentity(
            accountId: Long?,
            next: ComposeIdentity?,
        ): ComposeUiState {
            val (chips, owned) = swapIdentityBcc(bcc.chips, identityBcc, identityBccOf(accountId, next))
            return copy(
                identity = next,
                bcc = bcc.copy(chips = chips),
                identityBcc = owned,
                // Back to the identity it was filled in with, its chips are all back: no longer a removal.
                identityBccRemoved = identityBccRemoved && owned != filledSender.identityBcc,
                showCcBcc = showCcBcc || chips.isNotEmpty(),
            )
        }

        /** The Bcc entries of [chosen], an identity of [account], as chips; none when it isn't stored. */
        private fun ComposeUiState.identityBccOf(
            account: Long?,
            chosen: ComposeIdentity?,
        ): List<RecipientChip> {
            val entries =
                chosen
                    ?.let { c -> identities[account]?.firstOrNull { it.identityId == c.identityId } }
                    ?.bcc
                    .orEmpty()
            return if (entries.isEmpty()) emptyList() else chipsOf(entries).chips
        }

        /**
         * The signature for [identity] of [accountId] (#1661): the identity's own when it has one, else the
         * account's. A failure to read it is [readSignature]'s.
         */
        private suspend fun signatureOf(
            accountId: Long,
            identity: ComposeIdentity?,
        ): Result<String?> {
            val own =
                identity?.let { c -> identitiesOf(accountId).firstOrNull { it.identityId == c.identityId } }?.signature
            return if (!own.isNullOrBlank()) Result.success(own) else readSignature(accountId)
        }

        /** The running draft or reply load, if any, and which one it is (#435). */
        private var loadJob: Job? = null
        private var loadGeneration = 0L

        /**
         * Runs a draft or reply load with the form locked. A newer load replaces an older one, so only the
         * newest unlocks the form; however it ends (applied, failed, timed out, nothing to open), it does.
         */
        private fun startLoad(
            onTimeout: ComposeError,
            load: suspend () -> Unit,
        ) {
            loadJob?.cancel()
            val generation = ++loadGeneration
            _state.update { it.copy(loadingContent = true) }
            loadJob =
                viewModelScope.launch {
                    try {
                        // Debug builds only (#453): held back so QA can see the locked form; outside the timeout,
                        // which is for the load itself. Release builds hold for 0.
                        debugTools.composeLoadHoldMs.takeIf { it > 0 }?.let { delay(it) }
                        if (withTimeoutOrNull(LOAD_TIMEOUT_MS) { load() } == null) {
                            _state.update { it.copy(error = onTimeout) }
                        }
                    } finally {
                        if (generation == loadGeneration) _state.update { it.copy(loadingContent = false) }
                    }
                }
        }

        /** Fills the screen from a saved draft (opening a Drafts folder message first if needed). */
        private fun openDraft(request: DraftRequest) {
            dropAttachmentCheck()
            _state.update { it.copy(openedDraft = request, signatureAdded = true) }
            startLoad(ComposeError.DRAFT_UNAVAILABLE) { loadDraft(request) }
        }

        private suspend fun loadDraft(request: DraftRequest) {
            val loaded =
                try {
                    // After any save already running (#1998 review): a left message's draft reopened at once shows
                    // what was left, not the text before it. The lock isn't held through the load, which can download:
                    // Back pressed meanwhile must not wait for it, nor see its draftId as one to delete.
                    saveLock.withLock {}
                    val id = request.draftId ?: request.messageId?.let { core.openDraft(it) } ?: return
                    id to core.getDraft(id)
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    _state.update { it.copy(error = ComposeError.DRAFT_UNAVAILABLE) }
                    return
                }
            val (id, draft) = loaded
            val cc = chipsOf(draft.cc)
            val bcc = chipsOf(draft.bcc)
            // Its identity's Bcc entries, so a switch takes them out (#1661).
            draft.identity?.let { identitiesOf(draft.accountId) }
            _state.update {
                val saved = bcc.chips.map(::bccKey).toSet()
                val identityBcc =
                    it.identityBccOf(draft.accountId, draft.identity).map(::bccKey).filter { k ->
                        k in
                            saved
                    }
                // Back to a saved draft: carry on writing at its end (#419).
                it
                    .withOutsideBody(draft.bodyText, cursorAtEnd = true)
                    .copy(
                        draftId = id,
                        fromAccountId = draft.accountId,
                        to = chipsOf(draft.to),
                        cc = cc,
                        bcc = bcc,
                        showCcBcc = it.showCcBcc || !cc.isEmpty || !bcc.isEmpty,
                        subject = draft.subject,
                        subjectRevision = it.subjectRevision + 1,
                        inReplyTo = draft.inReplyTo,
                        references = draft.references,
                        forwardAttachmentsOf = draft.forwardAttachmentsOf,
                        forwardExcluded = draft.forwardExcluded,
                        forwardedFiles = null,
                        priority = draft.priority,
                        requestReadReceipt = draft.requestReadReceipt,
                        // Its identity too (#1661); its Bcc is in the saved Bcc field already.
                        identity = draft.identity,
                        identityBcc = identityBcc.toSet(),
                        matchedAddress = draft.identity,
                        matchedAccountId = draft.accountId,
                        // A saved draft, or one back from Undo send, keeps its files and formatting (#975).
                        attachments = draft.attachments,
                        bodyStyles = draft.rich?.let { rich -> stylesFromRichDoc(draft.bodyText, rich) }.orEmpty(),
                        plainTextOnly = draft.rich == null,
                    ).withSecurityOf(draft, opened = true)
                    .filledFromOutside()
            }
            refreshForwarded()
        }

        /**
         * Reads which of the forward original's files go along (#1349), for their chips. Read again whenever the
         * user's own files change: one of theirs with the same bytes hides a forwarded file, and removing theirs
         * lists it again, so a file never goes out unseen. A read that fails leaves the list unknown, and the screen
         * says the original's files will be included, as before; unless the last list was read for these same own
         * files, which it keeps, so the chips (and the files removed from them) stay in sight. A list read for other
         * own files may hide one that now goes out (#1349 review).
         */
        private fun refreshForwarded() {
            forwardedJob?.cancel()
            val s = _state.value
            val original = s.forwardAttachmentsOf
            if (original == null) {
                _state.update { it.copy(forwardedFiles = null) }
                return
            }
            val own = s.attachments
            forwardedJob =
                viewModelScope.launch {
                    val files =
                        try {
                            core.forwardAttachments(original, own)
                        } catch (e: CancellationException) {
                            throw e
                        } catch (e: Exception) {
                            runCatching { Log.w(CoreLog.TAG, "compose: forwarded files of $original not read") }
                            _state.value.forwardedFiles.takeIf { forwardedReadFor == (original to own) }
                        }
                    val current = _state.value
                    if (current.forwardAttachmentsOf == original && current.attachments == own) {
                        forwardedReadFor = if (files != null) original to own else null
                        _state.update { it.copy(forwardedFiles = files) }
                    }
                }
        }

        private var saveJob: Job? = null

        /**
         * Every draft save, and every delete of the message's draft, holds this (#1352): a save reads the
         * draftId the one before it stored, so two never make two drafts, and a delete comes after a save
         * still running.
         */
        private val saveLock = Mutex()

        /**
         * Moves on when the message is sent, scheduled, discarded or reset (#1352). The blocking
         * core.saveDraft can't be stopped, so a save running then still makes its draft: it deletes a draft
         * it made rather than keep it, and doesn't give its id to the next message.
         */
        private var saveGeneration = 0L

        /**
         * The draftId of each message whose screen left without closing it, by its [saveGeneration], until
         * [finishLeft] saves it (#1989). A save of that message still running stores the draft it makes here, rather
         * than delete it, so the message is kept in that one draft, and the next message never gets its id.
         */
        private val leftDraftIds = mutableMapOf<Long, Long?>()

        /** The [saveGeneration] of the message being discarded, which [finishLeft] keeps nothing of (#1989). */
        private var discardedAt = -1L

        /**
         * Ends the message for any save still running (#1352). Returns the accounts the draft moved off (#1254),
         * for the caller to push once its own delete is queued, so their old copies go soon (#1554 review).
         */
        private fun endSaves(): List<Long> {
            saveJob?.cancel()
            saveGeneration++
            return movedOff.toList().also { movedOff.clear() }
        }

        /** Pushes [accounts] and [account], after the draft's delete is queued (#1554 review). */
        private fun pushAll(
            accounts: List<Long>,
            account: Long?,
        ) = (listOfNotNull(account) + accounts).distinct().forEach(core::uploadDraftsSoon)

        /** Pushes [extra] and the accounts the draft moved off, so their server copies change soon (#1254). */
        private fun pushMovedOff(extra: Long? = null) {
            val accounts = (listOfNotNull(extra) + movedOff).distinct()
            movedOff.clear()
            accounts.forEach(core::uploadDraftsSoon)
        }

        /** The accounts this message's From was changed from: a draft moved off one leaves its delete to push (#1254). */
        private val movedOff = mutableSetOf<Long>()

        /** Deletes [id] after any save still running, which may still write to it (#1352). */
        private suspend fun deleteAfterSaves(id: Long) = saveLock.withLock { deleteQuietly(id) }

        /** Saves a draft [AUTOSAVE_MS] after the last edit. */
        private fun scheduleSave() {
            saveJob?.cancel()
            saveJob =
                viewModelScope.launch {
                    delay(AUTOSAVE_MS)
                    saveNow()
                }
        }

        /**
         * Saves the message as a draft now, if there is anything to keep. Returns whether it is saved.
         * [generation] is the message the caller saves: if it has ended by the time a save before this one
         * lets go of the lock, the state is another message's, and nothing is saved (#1352).
         */
        private suspend fun saveNow(generation: Long = saveGeneration): Boolean =
            saveLock.withLock { saveLocked(generation) }

        /** [saveNow]'s work, with [saveLock] held. */
        private suspend fun saveLocked(generation: Long): Boolean {
            if (generation != saveGeneration) return false
            // Read under the lock: a save before this one may have just stored the draftId (#1352).
            val s = _state.value
            // Nothing new to keep while a draft or reply loads; saving now would make a second draft (#435).
            if (s.loadingContent) return true
            // Nothing the user changed (#1986): an untouched reply, signature or link keeps no draft.
            if (!s.worthSaving || s.sending || s.result != null) return false
            val draft = s.toDraft() ?: return false
            return saveDraftNow(generation, s.draftId, draft)
        }

        /** [saveNow]'s call, under [saveLock]. */
        private suspend fun saveDraftNow(
            generation: Long,
            draftId: Long?,
            draft: ComposeDraft,
        ): Boolean =
            try {
                // Not cancellable: the blocking call makes the draft anyway, and its id must not be lost (#1352).
                withContext(NonCancellable) {
                    val id = writeDraft(draftId, draft)
                    when {
                        generation == saveGeneration -> _state.update { it.copy(draftId = id, draftWritten = true) }
                        // Its screen left without closing it (#1989): finishLeft saves the message into this draft.
                        generation in leftDraftIds -> leftDraftIds[generation] = id
                        // Sent, discarded or reset meanwhile: a draft made just now (new, or moved to another
                        // account, #1254) belongs to no message.
                        id != draftId -> deleteQuietly(id)
                    }
                }
                true
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                // It stays on screen; the next edit or close tries again.
                false
            }

        /** Saves [draft] into [draftId], or as a new draft when that one is gone. Returns the draft's id. */
        private suspend fun writeDraft(
            draftId: Long?,
            draft: ComposeDraft,
        ): Long =
            try {
                core.saveDraft(draftId, draft)
            } catch (e: DraftFailure.NotFound) {
                // Gone meanwhile, e.g. moved by a save that ran past a failed Send (#1554 review): what's on screen is
                // kept as a new draft.
                if (draftId == null) throw e
                core.saveDraft(null, draft)
            }

        /**
         * The screen of [session] left for good, not for a rotation, without closing its message (#2853 review): an
         * account switch or the app lock removed it. A message being sent, or sent with its result not yet handled,
         * ends now, so its outcome reaches [leftResults] when the send ends, not at the next Compose's [start], after
         * its Undo window. A message still being written is left to [start] (#1989): a home kept while Add account
         * is in front gives the same session back, and its message stays open.
         */
        fun screenGone(session: Long) {
            if (session != startedSession || session == closedSession) return
            val s = _state.value
            if (!s.sending && s.result == null) return
            finishLeft()
            goneSession = session
        }

        /** The session [screenGone] ended: its screen coming back closes (#2853 self-review). */
        private var goneSession: Long? = null

        /**
         * Ends the message on screen when its screen left without closing it (#1989): what was typed is saved as a
         * draft of its own account and pushed, then the screen is [reset] for the next message at once, without
         * waiting for the save. A message emptied has its draft deleted, as on Close. Nothing is kept of a reply or
         * draft still loading (nothing new to keep), of a message being discarded, or of one being sent or already
         * sent, which keeps its own outcome. Shared and picked files still being read are dropped, with a log line:
         * the read belongs to the screen that left, and [sharedFilesRead] and [pickedFilesRead] ignore it once the
         * state is reset; waiting for it would hold up the next message (#1960 review).
         */
        private fun finishLeft() {
            val s = _state.value
            // Being discarded: nothing to keep, and its delete runs on.
            val open = discardedAt != saveGeneration && !s.loadingContent && !s.sending && s.result == null
            val dropped = s.readsPending
            if (dropped) runCatching { Log.w(CoreLog.TAG, "compose: files still being read dropped") }
            // A pick's names alone aren't worth a draft (#1960 review): only what was typed is kept.
            val kept = s.copy(sharedFiles = null, pickedFiles = null)
            // Kept and dropped as on Close (#1986, merged with #1989): an untouched reply or link keeps no draft. Files
            // still being read count, as the user brought them, so what came with them is kept.
            val draft = kept.toDraft()?.takeIf { open && s.worthSaving && kept.hasContent }
            val emptied = open && draft == null && kept.dropsDraft
            val generation = saveGeneration
            // Pushed once the draft's move or delete is queued (#1554 review), not at reset().
            val moved = movedOff.toList().also { movedOff.clear() }
            if (draft != null || emptied) leftDraftIds[generation] = s.draftId
            // A send that ended just as the screen left, before it handled the result (#1997): said by the host.
            s.result?.takeIf { it.isSendOutcome() }?.let(leftResults::post)
            reset()
            // Read under the lock: a save of that message still running stored its draft here.
            when {
                // Kept as new if its draft is gone (#1998 review): a stale id after a move can't be told from a
                // delete in Drafts, and losing what was typed is worse.
                draft != null -> keepLeft(draft, moved) { leftDraftIds.remove(generation) }
                emptied ->
                    viewModelScope.launch {
                        // Waiting for the lock too (#1998 review): a cleared view model still deletes it.
                        withContext(NonCancellable) {
                            saveLock.withLock {
                                val id = leftDraftIds.remove(generation)
                                id?.let { deleteQuietly(it) }
                                pushAll(moved, s.fromAccountId.takeIf { id != null })
                            }
                        }
                    }
                else -> pushAll(moved, null)
            }
        }

        /**
         * Saves [draft] of a message whose screen has left (#1989) into the draft [draftId] gives (read under
         * [saveLock]), or a new one, and pushes it with the accounts in [moved]. A failure (the account was removed) is
         * logged by its error's class.
         */
        private fun keepLeft(
            draft: ComposeDraft,
            moved: List<Long>,
            draftId: () -> Long?,
        ) {
            viewModelScope.launch {
                // Waiting for the lock too (#1998 review): a view model cleared meanwhile still saves the message.
                withContext(NonCancellable) {
                    val saved =
                        saveLock.withLock {
                            try {
                                writeDraft(draftId(), draft)
                                true
                            } catch (e: CancellationException) {
                                throw e
                            } catch (e: Exception) {
                                runCatching {
                                    Log.w(CoreLog.TAG, "compose: left draft not saved: ${e::class.simpleName}")
                                }
                                false
                            }
                        }
                    // On the server soon, as a closed draft is (#1471).
                    pushAll(moved, draft.accountId.takeIf { saved })
                }
            }
        }

        /**
         * True when the screen left while [draft] was being sent (#1989): its outcome is not the next message's, so it
         * is not shown on it but handed to [leftResults] (#1997), and a failed send is kept as that message's draft
         * rather than lost.
         */
        private fun leftDuringSend(
            opening: Long,
            failed: Boolean,
            draft: ComposeDraft,
            draftId: Long?,
            moved: List<Long>,
            outcome: ComposeResult? = null,
        ): Boolean {
            if (opening == messageGeneration) return false
            // Not into a draft the next message has open (#1998 self-review): that one is kept as a new draft.
            if (failed) keepLeft(draft, moved) { draftId?.takeIf { it != _state.value.draftId } }
            // Said by the host, which outlives the screen that left (#1997).
            if (!failed) outcome?.let(leftResults::post)
            return true
        }

        private fun ComposeUiState.toDraft(): ComposeDraft? {
            val account = fromAccountId ?: return null

            // Half-typed recipients are kept too.
            fun entries(f: RecipientFieldState) = f.chips.map { it.text } + listOf(f.input).filter { it.isNotBlank() }
            return ComposeDraft(
                priority = priority,
                requestReadReceipt = requestReadReceipt,
                accountId = account,
                to = entries(to),
                cc = entries(cc),
                bcc = entries(bcc),
                subject = subject,
                bodyText = body,
                inReplyTo = inReplyTo,
                references = references,
                attachments = attachments,
                forwardAttachmentsOf = forwardAttachmentsOf,
                forwardExcluded = forwardExcluded,
                rich = richDoc(),
                identity = identity,
                security = security(),
            )
        }

        /**
         * The security a reply or reopened draft came with (#529), behind the crypto flag; without it, none, as before.
         * A reply the core made encrypted answers encrypted mail: it starts encrypted and asks before that goes. A
         * draft's own choice is [chosen], so the recommendation doesn't change it.
         */
        private fun ComposeUiState.withSecurityOf(
            draft: ComposeDraft,
            opened: Boolean,
        ): ComposeUiState {
            val security = draft.security.takeIf { CryptoUi.enabled }
            // A new reply: the core turned encryption on because the original was encrypted. A reopened draft (or one
            // back from Undo) doesn't say why it was encrypted, so a reply or forward draft saved encrypted is taken as
            // such and still asks before it goes plain: the extra question is the safe side (#529 review).
            val answers = draft.inReplyTo != null || draft.references.isNotEmpty() || draft.forwardAttachmentsOf != null
            val replyToEncrypted = security?.encrypt == true && (!opened || answers)
            // Only a draft saved with a choice keeps it; one saved before any (security null) follows the advice. One
            // signed but not encrypted doesn't say whether Encrypt was turned off, so it follows the advice too: a
            // wrong Encrypt asks at Send, a wrong plain one would go without a word (#529 review).
            val chosen = opened && security != null && (security.encrypt || !security.sign)
            return copy(
                sign = security?.sign == true,
                encrypt = security?.encrypt == true,
                securityScheme = security?.scheme,
                replyToEncrypted = replyToEncrypted,
                originalEncrypted = security?.encrypt == true && !opened,
                encryptChosen = chosen || replyToEncrypted,
                missingKeys = null,
                forgotAttachment = null,
                confirmingPlainReply = false,
                // Its advice is read again, for this message's recipients and scheme (#529 review).
                encryptionAdvice = null,
                recipientKeys = emptyMap(),
                adviceFor = null,
                adviceFailedFor = null,
                adviceRound = adviceRound + 1,
                checkingKeys = false,
                checkingAttachment = false,
            )
        }

        /**
         * The account's signature. A signature that can't be read must not crash compose (#435 review): the
         * failure is logged by account id only, and the caller goes on without changing the signature.
         */
        private suspend fun readSignature(accountId: Long): Result<String?> =
            try {
                Result.success(core.signatureFor(accountId))
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                runCatching { Log.w(CoreLog.TAG, "compose: no signature for account $accountId") }
                Result.failure(e)
            }

        /** Which signature lookup is the newest; an older one's result is dropped (#449). */
        private var signatureGeneration = 0L

        /** A new message's first signature hasn't been put in yet: the next lookup to land adds it (#449). */
        private var signatureToAdd = false

        /** Adds the From account's signature to a new message, once; [pickDefault] as in [lookUpSignature]. */
        private fun addSignature(
            accountId: Long,
            pickDefault: Boolean = false,
        ) {
            _state.update { it.copy(signatureAdded = true) }
            signatureToAdd = true
            lookUpSignature(accountId, pickDefault)
        }

        /**
         * Looks up [accountId]'s signature and puts it in the message: added, if the new message has none yet,
         * otherwise swapped for the current one. Latest wins (#449): the result applies only if no newer lookup
         * started meanwhile and From is still [accountId], so lookups finishing out of order (a slow first
         * signature, fast From switches) can't add a second signature or one for the wrong account.
         *
         * The signature is the chosen identity's when it has one (#1661). With [pickDefault], From has just moved to
         * [accountId] and its default identity is chosen first.
         */
        private fun lookUpSignature(
            accountId: Long,
            pickDefault: Boolean = false,
        ) {
            val generation = ++signatureGeneration
            viewModelScope.launch {
                fun stale() = generation != signatureGeneration || _state.value.fromAccountId != accountId
                if (pickDefault) {
                    identitiesOf(accountId)
                    val chosen = defaultIdentityOf(accountId)
                    if (stale()) return@launch
                    _state.update { it.withIdentity(accountId, chosen) }
                }
                val identity = _state.value.identity
                // One that can't be read: the message keeps the signature it has.
                val signature = signatureOf(accountId, identity).getOrElse { return@launch }
                if (stale() || _state.value.identity != identity) return@launch
                val adding = signatureToAdd
                signatureToAdd = false
                _state.update {
                    if (adding) {
                        if (signature == null) return@update it
                        val signed = core.applySignature(it.body, signature, DraftKind.NEW)
                        // The styles follow the text (#989 review): a reopened draft's formatting stays put.
                        // Only the signature joins what was filled in, never text typed before it came (#1986).
                        val filledBody = core.applySignature(it.filled.body, signature, DraftKind.NEW)
                        return@update it
                            .withOutsideBody(signed)
                            .copy(
                                signature = signature,
                                bodyStyles = restyle(it.body, signed, it.bodyStyles),
                                filled = it.filled.restyled(filledBody),
                            )
                    }
                    // Only above a reply's quote or a forward: a forwarded mail of the user's can hold the same block.
                    // A reopened draft's kind isn't known, so the core takes the topmost copy there.
                    val kind =
                        when {
                            it.prefilledFor != null ->
                                if (it.prefilledFor.kind == ReplyKind.FORWARD) DraftKind.FORWARD else DraftKind.REPLY
                            it.openedDraft != null -> null
                            else -> DraftKind.NEW
                        }
                    val swapped =
                        core.swapSignature(it.body, it.signature, signature, it.prefilledFor?.quoteHeader, kind)
                    // An edited signature stays, and keeps being the one to match.
                    val kept = swapped == it.body && it.signature != null && it.signature != signature
                    val changed =
                        if (swapped != it.body) {
                            // The same swap in what was filled in (#1986): a From switch alone is no edit.
                            val filledBody =
                                core.swapSignature(
                                    it.filled.body,
                                    it.signature,
                                    signature,
                                    it.prefilledFor?.quoteHeader,
                                    kind,
                                )
                            it.withOutsideBody(swapped).copy(
                                bodyStyles = restyle(it.body, swapped, it.bodyStyles),
                                filled = it.filled.restyled(filledBody),
                            )
                        } else {
                            it
                        }
                    changed.copy(signature = if (kept) it.signature else signature)
                }
            }
        }

        /**
         * Chooses [accountId]'s default identity without touching the signature (#1661), for a prefilled message.
         * Dropped if From or the identity changed meanwhile (any newer lookup).
         */
        private fun pickDefaultIdentity(accountId: Long) {
            val generation = signatureGeneration
            viewModelScope.launch {
                identitiesOf(accountId)
                val chosen = defaultIdentityOf(accountId) ?: return@launch
                if (generation != signatureGeneration || _state.value.fromAccountId != accountId) return@launch
                _state.update { if (it.identity == null) it.withIdentity(accountId, chosen) else it }
            }
        }

        /** Fills the screen with the core's reply draft: recipients as chips, subject, quoted body. */
        private fun prefill(reply: ReplyRequest) {
            // A reply is a message of its own (#1989): it never saves into another message's draft, nor does a save of
            // one still running give it its draftId back. Its In-Reply-To and References come with the load.
            endSaves().forEach(core::uploadDraftsSoon)
            dropAttachmentCheck()
            _state.update {
                it.copy(
                    prefilledFor = reply,
                    signatureAdded = true,
                    draftId = null,
                    openedDraft = null,
                    inReplyTo = null,
                    references = emptyList(),
                )
            }
            startLoad(ComposeError.REPLY_UNAVAILABLE) { loadReply(reply) }
        }

        private suspend fun loadReply(reply: ReplyRequest) {
            val draft =
                try {
                    core.prepareReply(reply.messageId, reply.kind, reply.quoteHeader)
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    _state.update { it.copy(error = ComposeError.REPLY_UNAVAILABLE) }
                    return
                }
            val cc = chipsOf(draft.cc)
            // The identity the original was sent to, from the core (#1661), with its signature and Bcc.
            identitiesOf(draft.accountId)
            // One that can't be read: the reply goes without it.
            val signature = signatureOf(draft.accountId, draft.identity).getOrNull()
            val kind = if (reply.kind == ReplyKind.FORWARD) DraftKind.FORWARD else DraftKind.REPLY
            val body = core.applySignature(draft.bodyText, signature, kind)
            _state.update {
                val from =
                    it
                        .copy(
                            fromAccountId = draft.accountId,
                            identity = null,
                            identityBcc = emptySet(),
                            bcc = chipsOf(draft.bcc),
                            matchedAddress = draft.identity,
                            matchedAccountId = draft.accountId,
                        ).withIdentity(draft.accountId, draft.identity)
                from
                    .withOutsideBody(body)
                    .copy(
                        to = chipsOf(draft.to),
                        cc = cc,
                        showCcBcc = from.showCcBcc || !cc.isEmpty,
                        subject = draft.subject,
                        subjectRevision = it.subjectRevision + 1,
                        signature = signature,
                        priority = draft.priority,
                        requestReadReceipt = draft.requestReadReceipt,
                        inReplyTo = draft.inReplyTo,
                        references = draft.references,
                        forwardAttachmentsOf = draft.forwardAttachmentsOf,
                        forwardExcluded = emptyList(),
                        forwardedFiles = null,
                        plainTextOnly = true,
                    ).withSecurityOf(draft, opened = false)
                    .filledFromOutside()
            }
            refreshForwarded()
        }

        /**
         * [entries] as chips. With [addressOnly], a chip with an address is just that address (#2273): no name to
         * show, and none sent, saved in a draft, or brought back by Backspace. One without stays as written.
         */
        private fun chipsOf(
            entries: List<String>,
            addressOnly: Boolean = false,
        ): RecipientFieldState =
            RecipientFieldState().withChips(
                entries.flatMap { entry ->
                    parse(entry, whole = true)
                        ?.entries
                        ?.map { it.toChip().let { chip -> if (addressOnly) chip.addressOnly() else chip } }
                        .orEmpty()
                },
            )

        /**
         * Picks the sending account, swapping in its signature if the old one wasn't edited. It starts as the account's
         * default identity (#1661).
         */
        fun onFromChange(accountId: Long) {
            if (_state.value.fromAccountId == accountId) {
                _state.update { it.copy(error = null) }
                return
            }
            switchFrom(accountId, null, pickDefault = true)
        }

        /**
         * Picks a line of the From picker (#1661): an account, or one of its identities. The old identity's Bcc
         * leaves the Bcc field and the new one's comes in, and an unedited signature is swapped for the new one's.
         */
        fun onFromChoice(choice: FromChoice) {
            val s = _state.value
            if (choice.accountId == s.fromAccountId && same(choice.identity, s.identity)) {
                _state.update { it.copy(error = null) }
                return
            }
            // A line without an identity is an account with none stored: its default, if one comes, is picked.
            switchFrom(choice.accountId, choice.identity, pickDefault = choice.identity == null)
        }

        /** The one way From changes, by account or by identity; [pickDefault] as in [lookUpSignature]. */
        private fun switchFrom(
            accountId: Long,
            identity: ComposeIdentity?,
            pickDefault: Boolean,
        ) {
            cancelCloseWait()
            val before = _state.value.fromAccountId
            _state.update { it.withIdentity(accountId, identity).copy(fromAccountId = accountId, error = null) }
            // Saved like any edit (#1254): the draft moves to the new account, and keeps the new identity (#1661).
            // Only a saved draft leaves anything on the old one (#1554 review).
            if (before != accountId && _state.value.draftId != null) before?.let { movedOff += it }
            scheduleSave()
            lookUpSignature(accountId, pickDefault)
        }

        /** Text typed into a recipient field. Finished entries (followed by a comma or semicolon) become chips. */
        fun onRecipientInput(
            which: RecipientField,
            text: String,
        ) {
            editField(which) { field ->
                val parsed = parse(text, whole = false) ?: return@editField field.copy(input = text, inputValid = false)
                val rest = parsed.rest
                field.withChips(parsed.entries.map { it.toChip() }).copy(
                    input = rest,
                    inputValid = isValidInput(rest),
                )
            }
            suggest(which, _state.value.field(which).input)
        }

        /** Looks up recipients for [prefix]: past correspondents, then device contacts if allowed. */
        private fun suggest(
            which: RecipientField,
            prefix: String,
        ) {
            suggesting?.cancel()
            if (prefix.isBlank()) {
                clearSuggestions()
                return
            }
            suggesting =
                viewModelScope.launch {
                    if (!deviceContacts.available && !settings.contactsPromptAnswered.first()) {
                        _state.update { it.copy(askContacts = true) }
                    }
                    val account = _state.value.fromAccountId
                    val past =
                        core.suggestContacts(account, prefix, MAX_SUGGESTIONS).map {
                            RecipientSuggestion(it.name, it.email, shownEmail = it.shownEmail)
                        }
                    val device = deviceContacts.search(prefix, MAX_SUGGESTIONS)
                    val merged = mergeSuggestions(past, device, MAX_SUGGESTIONS)
                    _state.update {
                        it.copy(
                            suggestions = merged,
                            suggestionsFor = which.takeIf { merged.isNotEmpty() },
                        )
                    }
                }
        }

        private fun clearSuggestions() {
            suggesting?.cancel()
            _state.update { it.copy(suggestions = emptyList(), suggestionsFor = null) }
        }

        /** The user tapped a suggestion: it replaces what was typed with a chip. */
        fun pickSuggestion(
            which: RecipientField,
            suggestion: RecipientSuggestion,
        ) {
            val name = suggestion.name.replace("\"", "").trim()
            val text = if (name.isEmpty()) suggestion.email else "\"$name\" <${suggestion.email}>"
            editField(which) { field ->
                val chips = parse(text, whole = true)?.entries?.map { it.toChip() }.orEmpty()
                field.withChips(chips).copy(input = "", inputValid = false)
            }
            clearSuggestions()
        }

        /**
         * Adds the picked files to the message (M2-04), and names in [ComposeUiState.attachNotice] each one that
         * wasn't attached (#1315): those [picked] refused already, and any that would take the attachments over
         * [MAX_ATTACHMENT_BYTES] together, so the person learns it now rather than at Send. A forward's files are
         * added by the core at send time and don't count toward this cap, which bounds what the user's own files
         * copy into memory; the size warning ([ComposeUiState.attachmentsTooLarge]) counts the kept ones (#1349
         * review). A file with the
         * same (non-empty) contents as one already attached isn't attached again (#1442). A pick replaces the last notice,
         * unless [keepNotice] (a read that overlapped another, #1960), which adds to it; a cancelled one (nothing
         * picked) changes nothing. Returns every file left out, those refused here included.
         */
        fun addAttachments(
            picked: PickedFiles,
            keepNotice: Boolean = false,
        ): List<RefusedFile> {
            if (picked.files.isEmpty() && picked.refused.isEmpty()) return emptyList()
            var addedAny = false
            var leftOut = emptyList<RefusedFile>()
            _state.update { s ->
                var total = s.attachments.sumOf { it.bytes.size.toLong() }
                val added = mutableListOf<ComposeAttachment>()
                val refused = picked.refused.toMutableList()
                for (file in picked.files) {
                    val size = file.bytes.size.toLong()
                    if (size > 0 && (s.attachments + added).any { it.bytes.contentEquals(file.bytes) }) {
                        // The same file again (#1442): one copy goes, and the notice says why there's no second.
                        refused += RefusedFile(file.filename, RefusedReason.ALREADY_ATTACHED, size)
                    } else if (total + size > MAX_ATTACHMENT_BYTES) {
                        refused += RefusedFile(file.filename, RefusedReason.TOO_LARGE, size)
                    } else {
                        added += file
                        total += size
                    }
                }
                addedAny = added.isNotEmpty()
                leftOut = refused
                val notice = if (keepNotice) s.attachNotice.orEmpty() + refused else refused
                s.copy(attachments = s.attachments + added, attachNotice = notice.ifEmpty { null })
            }
            // Kept by autosave too, not only on close (#1414); nothing to save when every file was refused.
            if (addedAny) {
                scheduleSave()
                refreshForwarded()
            }
            return leftOut
        }

        /**
         * A share read and a pick read overlapped (#1960): the one that ends second adds to the notice of the first
         * rather than wiping it, so a file left out by either is named.
         */
        private var readsOverlapped = false

        /** A close's save runs (#2873 self-review): a pick now would be neither read nor saved, so none is taken. */
        private var closing = false

        /**
         * The files another app shared were read (#1341): [picked] is added as a pick is, once. A result for files
         * that are no longer waiting (a second read finishing after the first) changes nothing.
         */
        fun sharedFilesRead(
            files: List<String>,
            picked: PickedFiles,
        ) {
            if (_state.value.sharedFiles != files) return
            _state.update { it.copy(sharedFiles = null) }
            filesRead(picked, keepDropped = true)
        }

        /**
         * The person picked [uris] with Attach (#1960): they wait in [ComposeUiState.pickedFiles] until the screen
         * has read them, after any picked before. A cancelled picker (none) changes nothing.
         */
        fun filesPicked(uris: List<String>) {
            // Not while a close runs (#2873 self-review): it would be neither read nor saved.
            if (uris.isEmpty() || closing) return
            _state.update { it.copy(pickedFiles = it.pickedFiles.orEmpty() + uris) }
        }

        /**
         * The files picked with Attach were read (#1960): [picked] is added, once. A result for a list that is no
         * longer waiting (a pick added meanwhile, a read started again after a rotation, or the message ended)
         * changes nothing.
         */
        fun pickedFilesRead(
            files: List<String>,
            picked: PickedFiles,
        ) {
            if (_state.value.pickedFiles != files) return
            _state.update { it.copy(pickedFiles = null) }
            filesRead(picked, keepDropped = readsOverlapped || _state.value.sharedFiles != null)
        }

        /**
         * The wait a close started is over (#2025 review): a "Saving the draft once the files are added" the screen
         * hasn't shown yet no longer applies, and would show beside the left-out file's notice, or on the next message.
         */
        private fun dropCloseNotices() = notices.drop { it == ComposeNotice.CLOSE_AFTER_FILES }

        /**
         * The person changed their mind about closing (#2041): an edit, or Discard then Keep editing. A close that was
         * waiting for the files no longer is, so the end of the read leaves Compose open, mid-sentence or not. The
         * files are still added. Does nothing when no close waits.
         */
        private fun cancelCloseWait() {
            if (!_state.value.closeWhenRead) return
            _state.update { it.copy(closeWhenRead = false) }
            dropCloseNotices()
        }

        private fun filesRead(
            picked: PickedFiles,
            keepDropped: Boolean,
        ) {
            val leftOut = addAttachments(picked, keepNotice = readsOverlapped)
            // A pick replaces the last notice, the share's left-out count with it (#1956), unless it overlapped one.
            if (!keepDropped && (picked.files.isNotEmpty() || picked.refused.isNotEmpty())) {
                _state.update { it.copy(attachDropped = 0) }
            }
            readsOverlapped = _state.value.readsPending
            // Closed while they were read (#1341 review): it closes now, the draft saved with them, once no other read
            // is left (#1960). With a file left out (by the reader, or here as already attached or too large) it stays
            // open instead, so its notice is seen rather than closed away; the notice wins over a close the other read
            // would make.
            val s = _state.value
            if (!s.closeWhenRead) return
            if (leftOut.isNotEmpty() || s.attachDropped > 0) {
                _state.update { it.copy(closeWhenRead = false) }
                dropCloseNotices()
            } else if (!s.readsPending) {
                _state.update { it.copy(closeWhenRead = false) }
                requestClose()
            }
        }

        /** The person closed the notice about files that weren't attached. */
        fun dismissAttachNotice() {
            _state.update { it.copy(attachNotice = null, attachDropped = 0) }
        }

        fun removeAttachment(index: Int) {
            cancelCloseWait()
            _state.update { s -> s.copy(attachments = s.attachments.filterIndexed { i, _ -> i != index }) }
            scheduleSave()
            refreshForwarded()
        }

        /** Leaves the forward original's file at [position] out of the message (#1349). */
        fun removeForwarded(position: UInt) {
            cancelCloseWait()
            _state.update { s ->
                // Kept in order, so the same removals always save as the same draft.
                if (position in s.forwardExcluded) {
                    s
                } else {
                    s.copy(forwardExcluded = (s.forwardExcluded + position).sorted())
                }
            }
            scheduleSave()
        }

        /** The contacts question was answered (either way); it isn't asked again. */
        fun contactsAnswered() {
            _state.update { it.copy(askContacts = false) }
            viewModelScope.launch { settings.setContactsPromptAnswered() }
        }

        /** Turns what is left in the field into chips, e.g. when it loses focus or Enter is pressed. */
        fun commitRecipient(which: RecipientField) {
            // Focus leaving the field makes a chip of what was already typed (#2873 self-review): not a change of
            // mind, so a close that waits for files still closes.
            editField(which, takesBackClose = false) { it.committed() }
            clearSuggestions()
        }

        fun removeRecipient(
            which: RecipientField,
            index: Int,
        ) = editField(which) { field ->
            if (index !in
                field.chips.indices
            ) {
                field
            } else {
                field.copy(chips = field.chips.filterIndexed { i, _ -> i != index })
            }
        }

        /** Backspace in an empty field puts the last chip's text back for editing. */
        fun editLastRecipient(which: RecipientField) =
            editField(which) { field ->
                val last = field.chips.lastOrNull()
                if (field.input.isNotEmpty() || last == null) {
                    field
                } else {
                    field.copy(chips = field.chips.dropLast(1), input = last.text, inputValid = last.isValid)
                }
            }

        fun showCcBcc() = _state.update { it.copy(showCcBcc = true) }

        /**
         * Text typed into the subject field. [baseRevision] is the [ComposeUiState.subjectRevision] the
         * field's text was based on (#429). An edit typed against an older revision doesn't replace the loaded
         * subject; the field takes the new one over. While a draft or reply loads the subject is read-only (#435),
         * and a refused edit also moves the revision, so the field drops it.
         */
        fun onSubjectChange(
            value: String,
            baseRevision: Long = _state.value.subjectRevision,
        ) {
            // Only an edit that is applied takes back a waiting close (#2041 review): not one the field echoes or a
            // load refuses.
            val s = _state.value
            if (!s.loadingContent && baseRevision == s.subjectRevision && value != s.subject) cancelCloseWait()
            _state.update {
                if (!it.loadingContent && baseRevision == it.subjectRevision) {
                    it.copy(subject = value)
                } else {
                    it.copy(subjectRevision = it.subjectRevision + 1)
                }
            }
            scheduleSave()
        }

        /**
         * Text typed into the body field. [baseRevision] is the [ComposeUiState.bodyRevision] the field's text
         * was based on. When an outside change landed since (a signature arriving while the user types), the
         * edit is moved onto the current body rather than replacing it, so neither is lost (#419, #430); if it
         * can't be placed, the outside change stays and the field takes it over. Main thread only (see
         * [bodyByRevision]).
         */
        fun onBodyChange(
            value: String,
            baseRevision: Long = _state.value.bodyRevision,
        ) {
            // Read-only while a draft or reply loads (#435): the load would overwrite it. A new revision tells
            // the field to drop what it shows and take the view model's body back.
            if (_state.value.loadingContent) {
                _state.update { it.copy(bodyRevision = it.bodyRevision + 1) }
                return
            }
            val bodyBefore = _state.value.body
            _state.update {
                if (baseRevision == it.bodyRevision) {
                    return@update it.copy(body = value, bodyStyles = restyle(it.body, value, it.bodyStyles))
                }
                val base = bodyByRevision.lastOrNull { (revision, _) -> revision == baseRevision }?.second
                val merged = base?.let { b -> rebaseEdit(b, value, it.body) }
                // The next late edit against the same revision starts from this one.
                rememberBody(baseRevision, value)
                if (merged == null) {
                    it.withOutsideBody(it.body)
                } else {
                    it.withOutsideBody(merged.text).copy(
                        bodyStyles = restyle(it.body, merged.text, it.bodyStyles),
                        // The cursor follows the keystroke, not the offset it had in the older text.
                        bodyCursor = merged.cursor,
                    )
                }
            }
            // Only an edit that changed the body takes back a waiting close (#2873 review): not a stale echo of it,
            // nor a late edit that couldn't be placed.
            if (_state.value.body != bodyBefore) cancelCloseWait()
            scheduleSave()
        }

        /** Bold or italic on the selection (M2-09). */
        fun format(
            start: Int,
            end: Int,
            format: InlineFormat,
        ) = editTakingBackClose { it.copy(bodyStyles = toggleFormat(it.body, it.bodyStyles, start, end, format)) }

        /** A link on the selection; null or blank removes it. */
        fun link(
            start: Int,
            end: Int,
            url: String?,
        ) = editTakingBackClose { it.copy(bodyStyles = setLink(it.body, it.bodyStyles, start, end, url)) }

        /**
         * Applies [change], and takes back a close that waits for files (#2041) when it changed anything (#2873
         * self-review): every edit after Back means the person is still writing.
         */
        private fun editTakingBackClose(change: (ComposeUiState) -> ComposeUiState) {
            val before = _state.value
            _state.update(change)
            if (_state.value != before) cancelCloseWait()
        }

        /** Makes the selected lines a list (or plain again); returns the new selection. */
        fun list(
            start: Int,
            end: Int,
            kind: ListKind,
        ): Pair<Int, Int> {
            val s = _state.value
            val edit = toggleList(s.body, s.bodyStyles, start, end, kind)
            cancelCloseWait()
            // A new revision even when the text is unchanged, so the field applies the selection (#419).
            _state.update { it.withOutsideBody(edit.text).copy(bodyStyles = edit.styles) }
            scheduleSave()
            return edit.selectionStart to edit.selectionEnd
        }

        fun setPlainTextOnly(plain: Boolean) = editTakingBackClose { it.copy(plainTextOnly = plain) }

        /** Sends the message with [priority] (#264); kept with its draft (#949), so a change is saved like an edit. */
        fun setPriority(priority: Priority) {
            val s = _state.value
            // Nothing is edited while sending, or while a draft or reply loads: the load overwrites the form (#435).
            if (s.priority == priority || s.loadingContent || s.sending) return
            cancelCloseWait()
            _state.update { it.copy(priority = priority) }
            scheduleSave()
        }

        /** Asks for a read receipt (#264); kept with its draft, so a change is saved like an edit, as the priority. */
        fun setRequestReadReceipt(request: Boolean) {
            val s = _state.value
            // As the priority: nothing is edited while sending, or while a draft or reply loads (#435).
            if (s.requestReadReceipt == request || s.loadingContent || s.sending) return
            cancelCloseWait()
            _state.update { it.copy(requestReadReceipt = request) }
            scheduleSave()
        }

        /**
         * Encrypts it (#529, behind the crypto flag), the user's choice: the recommendation no longer changes it. Off on
         * a reply to encrypted mail asks first ([confirmPlainReply]): its quote would go unencrypted.
         */
        fun setEncrypt(on: Boolean) {
            val s = _state.value
            if (!CryptoUi.enabled || s.encrypt == on || s.loadingContent || s.sending) return
            if (!on && s.replyToEncrypted) {
                _state.update { it.copy(confirmingPlainReply = true) }
                return
            }
            cancelCloseWait()
            _state.update { it.copy(encrypt = on, encryptChosen = true) }
            scheduleSave()
        }

        /** Turns encryption off on a reply to encrypted mail, as confirmed (#529). */
        fun confirmPlainReply() {
            val s = _state.value
            if (!s.confirmingPlainReply) return
            if (s.loadingContent || s.sending) {
                _state.update { it.copy(confirmingPlainReply = false) }
                return
            }
            cancelCloseWait()
            _state.update { it.copy(confirmingPlainReply = false, encrypt = false, encryptChosen = true) }
            scheduleSave()
        }

        /** Keeps a reply to encrypted mail encrypted (#529). */
        fun keepEncrypted() = _state.update { it.copy(confirmingPlainReply = false) }

        /** Signs it with the account's own key (#529, behind the crypto flag); saved like an edit, as the priority. */
        fun setSign(on: Boolean) {
            val s = _state.value
            if (!CryptoUi.enabled || s.sign == on || s.loadingContent || s.sending) return
            cancelCloseWait()
            _state.update { it.copy(sign = on) }
            scheduleSave()
        }

        /** Sends it again, unencrypted to everyone, as the user chose after missing keys (#529); a scheduled one again. */
        fun sendUnencrypted() {
            val prompt = _state.value.missingKeys ?: return
            // A resend that can't start now keeps the question, rather than closing it with nothing sent (#529 review).
            if (!_state.value.canSend) return
            _state.update { it.copy(missingKeys = null) }
            val sendAt = prompt.sendAt
            if (sendAt != null) schedule(sendAt, allowUnencrypted = true) else send(allowUnencrypted = true)
        }

        /** Sends nothing after missing keys (#529): the message stays on screen as it is. */
        fun cancelMissingKeys() = _state.update { it.copy(missingKeys = null) }

        /**
         * "Send anyway" after "Forgot the attachment?" (#3019): sends it, or schedules it, as it was going to, and
         * doesn't ask again for this text.
         */
        fun sendWithoutAttachment() {
            val prompt = _state.value.forgotAttachment ?: return
            if (!_state.value.canSend) return
            _state.update { it.copy(forgotAttachment = null) }
            attachmentWaivedFor = _state.value.subject to _state.value.body
            val sendAt = prompt.sendAt
            if (sendAt != null) schedule(sendAt) else send()
        }

        /** "Add attachment", or the question dismissed (#3019): sends nothing; the message stays as it is. */
        fun cancelForgotAttachment() = _state.update { it.copy(forgotAttachment = null) }

        /**
         * Whether [s] may need "Forgot the attachment?" (#3019): it carries none of its own and its text isn't one the
         * user already chose to send without. A forward's files are the core's to count.
         */
        private fun mayForgetAttachment(s: ComposeUiState) =
            s.attachments.isEmpty() && attachmentWaivedFor != (s.subject to s.body)

        /**
         * Ends the "Forgot the attachment?" check of the message being replaced (#3019 review): a share or mail link, a
         * draft or a reply opened in its place. Done as the new one starts, not when its load ends, so a load that
         * fails can't leave the old check to send the old message with no Send tap.
         */
        private fun dropAttachmentCheck() {
            attachmentCheck?.cancel()
            attachmentCheck = null
            attachmentWaivedFor = null
            _state.update { if (it.checkingAttachment) it.copy(checkingAttachment = false) else it }
        }

        /**
         * Asks the core whether [committed] mentions a file and carries none (#3019), with the setting on. If so, the
         * screen asks "Forgot the attachment?" (for the scheduled [sendAt], if any); if not, runs [then]. Nothing runs
         * when the message was closed or sent meanwhile, or replaced by another (a share or mail link, a draft or
         * reply loaded, which bump [ComposeUiState.adviceRound]: #3019 review). A check that fails counts as no: it
         * never stops a send.
         */
        private fun checkAttachment(
            committed: ComposeUiState,
            accountId: Long,
            sendAt: Long?,
            then: () -> Unit,
        ) {
            // A second tap while this message's check runs isn't taken; one left from a replaced message is dropped.
            if (attachmentCheck?.isActive == true && _state.value.checkingAttachment) return
            attachmentCheck?.cancel()
            _state.value = committed.copy(checkingAttachment = true)
            val opening = messageGeneration
            val round = committed.adviceRound
            val draft = committed.toDraft(accountId, allowUnencrypted = false)
            attachmentCheck =
                viewModelScope.launch {
                    val forgot =
                        settings.attachmentReminder.first() &&
                            try {
                                core.forgotAttachment(draft)
                            } catch (e: CancellationException) {
                                throw e
                            } catch (_: Exception) {
                                false
                            }
                    if (opening != messageGeneration || _state.value.adviceRound != round) return@launch
                    _state.update { it.copy(checkingAttachment = false) }
                    val now = _state.value
                    if (now.sending || now.result != null || now.confirmingDiscard) return@launch
                    if (forgot) {
                        _state.update { it.copy(forgotAttachment = ForgotAttachmentPrompt(sendAt)) }
                    } else {
                        then()
                    }
                }
        }

        /**
         * Asks the core for the recommendation for [query]'s recipients (#529), and while encryption isn't chosen, turns
         * it on for [AutocryptRecommendation.ENCRYPT]. Set this way, it is no edit of the user's. It never turns it off
         * (#529 review): once on, a recipient with no key is asked about at Send, in the missing-keys dialog. It is
         * Autocrypt's, so OpenPGP's: an S/MIME message gets none.
         */
        private suspend fun refreshAdvice(query: KeyQuery) {
            val account = query.accountId
            val openPgp = query.scheme == null || query.scheme == SecurityScheme.OPEN_PGP
            val read =
                if (account == null || query.addresses.isEmpty() || !openPgp) {
                    Result.success(null)
                } else {
                    recommendation(account, query.addresses, query.replyToEncrypted)
                }
            val advice = read.getOrNull()
            // The advice for them all first: it is what Send waits for, and what turns encryption on.
            _state.update {
                // Read for recipients since changed: the newer read sets it.
                if (it.keyQuery() != query) return@update it
                // A read that failed is no advice (#529 review): Send must not take it as "plain", so it isn't in.
                if (read.isFailure) {
                    return@update it.copy(encryptionAdvice = null, recipientKeys = emptyMap(), adviceFailedFor = query)
                }
                val next =
                    it.copy(
                        encryptionAdvice = advice,
                        recipientKeys = emptyMap(),
                        adviceFor = query,
                        adviceFailedFor = null,
                    )
                if (it.encryptChosen || it.encrypt || advice != AutocryptRecommendation.ENCRYPT) return@update next
                next.copy(encrypt = true, filled = next.filled.copy(encrypt = true))
            }
            if (account == null || advice == null) return
            // Then each recipient's, for the chips and the names in the advice.
            val each =
                buildMap {
                    for (address in query.addresses) {
                        recommendation(account, listOf(address), false).getOrNull()?.let { put(address, it) }
                    }
                }
            // All Disable can mean the account has no key of its own, not that the recipients have none: then no
            // recipient is named or marked as keyless, and the advice stays general (#529 review).
            val perRecipient = each.takeIf { m -> m.values.any { it != AutocryptRecommendation.DISABLE } } ?: emptyMap()
            _state.update { if (it.keyQuery() == query) it.copy(recipientKeys = perRecipient) else it }
        }

        /**
         * Whether Send must wait for the advice of [s]'s recipients first (#529 review): while encryption is neither on
         * nor chosen, the advice decides whether it goes encrypted, and a recipient just made a chip has none yet.
         */
        private fun awaitsAdvice(s: ComposeUiState) =
            CryptoUi.enabled && !s.encrypt && !s.encryptChosen && s.adviceFor != s.keyQuery()

        /**
         * Shows [committed] (its typed recipients now chips, so their advice is read) with Send and Schedule held, and
         * once that advice is in, runs [then], unless the message was closed or another one started meanwhile. Advice
         * that doesn't come in [ADVICE_WAIT_MS], or couldn't be read, sends nothing (#529 review): the user is told and
         * can try again, which reads advice that couldn't be read again.
         */
        private fun waitForAdvice(
            committed: ComposeUiState,
            then: () -> Unit,
        ) {
            val retry = committed.adviceFailedFor == committed.keyQuery()
            val waiting =
                committed.copy(checkingKeys = true, adviceRound = committed.adviceRound + if (retry) 1 else 0)
            _state.value = waiting
            val opening = messageGeneration
            val round = waiting.adviceRound
            viewModelScope.launch {
                val gone = { s: ComposeUiState ->
                    opening != messageGeneration || s.adviceRound != round || s.result != null
                }
                val failed = { s: ComposeUiState -> s.adviceFailedFor == s.keyQuery() }
                val ready =
                    withTimeoutOrNull(ADVICE_WAIT_MS) { _state.first { gone(it) || !awaitsAdvice(it) || failed(it) } }
                if (gone(_state.value)) {
                    _state.update { if (it.adviceRound == round) it.copy(checkingKeys = false) else it }
                    return@launch
                }
                if (ready == null || (awaitsAdvice(_state.value) && failed(_state.value))) {
                    _state.update { it.copy(checkingKeys = false, error = ComposeError.KEYS_NOT_CHECKED) }
                    return@launch
                }
                _state.update { it.copy(checkingKeys = false) }
                then()
            }
        }

        /**
         * Drops a Send or Schedule waiting for the advice (#529 review): closing or discarding wins, even while its
         * save still runs. A new round also reads the advice again, as for a new message.
         */
        private fun stopAdviceWait() {
            // The attachment check too (#3019 review): a Send waiting on it never goes out after Close or Discard.
            attachmentCheck?.cancel()
            _state.update { if (it.checkingAttachment) it.copy(checkingAttachment = false) else it }
            _state.update {
                if (it.checkingKeys) it.copy(checkingKeys = false, adviceRound = it.adviceRound + 1) else it
            }
        }

        /**
         * The core's recommendation (null: none), or a failure when it can't be read: a failed read must not crash
         * compose, nor count as advice (#529 review).
         */
        private suspend fun recommendation(
            accountId: Long,
            recipients: List<String>,
            replyToEncrypted: Boolean,
        ): Result<AutocryptRecommendation?> =
            try {
                Result.success(core.encryptionRecommendation(accountId, recipients, replyToEncrypted))
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                runCatching { Log.w(CoreLog.TAG, "compose: encryption recommendation not read for account $accountId") }
                Result.failure(e)
            }

        fun dismissError() {
            bannerHadMarks = false
            _state.update { it.copy(error = null, errorAddresses = emptyList()) }
        }

        /**
         * Whether the "some addresses aren't valid" banner has shown a marked chip (#1461 review): only then can edits
         * fix it. A server's banner that marked none (an entry it named that the field doesn't have) stays until
         * dismissed or the next Send, however the person types.
         */
        private var bannerHadMarks = false

        /**
         * The subject and body the user chose "Send anyway" for (#3019): not asked about again until either changes.
         * Cleared by [reset], so the next message is asked about afresh.
         */
        private var attachmentWaivedFor: Pair<String, String>? = null

        /**
         * The "Forgot the attachment?" check running for a Send or Schedule tap (#3019): both are off meanwhile
         * ([ComposeUiState.checkingAttachment]), and Close or Discard cancels it.
         */
        private var attachmentCheck: Job? = null

        fun send() = send(allowUnencrypted = false)

        /**
         * Sends it; with [allowUnencrypted], the user confirmed it may go unencrypted to recipients with no key (#529).
         * It first asks about a forgotten attachment, unless [attachmentChecked] (#3019), then waits for the
         * recommendation of the recipients being sent to, those added meanwhile too.
         */
        private fun send(
            allowUnencrypted: Boolean,
            attachmentChecked: Boolean = false,
        ) {
            val current = _state.value
            if (!current.canSend) return
            bannerHadMarks = false
            val committed =
                current.copy(
                    to = current.to.committed(),
                    cc = current.cc.committed(),
                    bcc = current.bcc.committed(),
                    error = null,
                    errorAddresses = emptyList(),
                )
            val accountId = committed.fromAccountId ?: return
            val all = committed.to.chips + committed.cc.chips + committed.bcc.chips
            if (all.any { !it.isValid }) {
                _state.value =
                    committed.copy(
                        error = ComposeError.INVALID_RECIPIENTS,
                        showCcBcc =
                            committed.showCcBcc || hasCcBcc(committed),
                    )
                return
            }
            if (!attachmentChecked && mayForgetAttachment(committed)) {
                checkAttachment(
                    committed,
                    accountId,
                    sendAt = null,
                ) { send(allowUnencrypted, attachmentChecked = true) }
                return
            }
            if (awaitsAdvice(committed)) {
                waitForAdvice(committed) { send(allowUnencrypted, attachmentChecked = true) }
                return
            }
            val moved = endSaves()
            _state.value = committed.copy(sending = true)
            val draft = committed.toDraft(accountId, allowUnencrypted)
            val opening = messageGeneration
            viewModelScope.launch {
                val delay = settings.undoSendSeconds.first()
                if (delay > 0) {
                    sendLater(draft, delay, committed.draftId, moved, opening)
                    return@launch
                }
                val outcome =
                    try {
                        Result.success(core.send(draft))
                    } catch (e: CancellationException) {
                        throw e
                    } catch (e: Exception) {
                        Result.failure(e)
                    }
                if (outcome.isSuccess) {
                    committed.draftId?.let { deleteAfterSaves(it) }
                    pushAll(moved, accountId.takeIf { committed.draftId != null })
                }
                val sentResult =
                    outcome.getOrNull()?.toComposeResult()
                if (leftDuringSend(opening, outcome.isFailure, draft, committed.draftId, moved, sentResult)) {
                    return@launch
                }
                if (outcome.isFailure) {
                    // Still this message's: the next close pushes them.
                    movedOff += moved
                }
                _state.update { s ->
                    outcome.fold(
                        onSuccess = {
                            s.copy(
                                sending = false,
                                result = sentResult,
                            )
                        },
                        onFailure = { e -> s.withFailure(e) },
                    )
                }
                if (outcome.isFailure) saveAgain()
            }
        }

        /**
         * After a failed send the message stays on screen, but a save running when Send was tapped has deleted
         * the draft it made (#1352): save it again.
         */
        private fun saveAgain() = scheduleSave()

        /** Scheduled send: queues the message for [sendAt] (Unix seconds) and closes. */
        fun schedule(sendAt: Long) = schedule(sendAt, allowUnencrypted = false)

        private fun schedule(
            sendAt: Long,
            allowUnencrypted: Boolean,
            attachmentChecked: Boolean = false,
        ) {
            val current = _state.value
            if (!current.canSend) return
            val committed =
                current.copy(to = current.to.committed(), cc = current.cc.committed(), bcc = current.bcc.committed())
            val accountId = committed.fromAccountId ?: return
            if ((committed.to.chips + committed.cc.chips + committed.bcc.chips).any { !it.isValid }) {
                _state.value = committed.copy(error = ComposeError.INVALID_RECIPIENTS)
                return
            }
            if (!attachmentChecked && mayForgetAttachment(committed)) {
                checkAttachment(
                    committed,
                    accountId,
                    sendAt,
                ) { schedule(sendAt, allowUnencrypted, attachmentChecked = true) }
                return
            }
            if (awaitsAdvice(committed)) {
                waitForAdvice(committed) { schedule(sendAt, allowUnencrypted, attachmentChecked = true) }
                return
            }
            val moved = endSaves()
            _state.value = committed.copy(sending = true, error = null)
            val draft = committed.toDraft(accountId, allowUnencrypted)
            val opening = messageGeneration
            viewModelScope.launch {
                try {
                    core.scheduleMessage(draft, sendAt)
                    committed.draftId?.let { deleteAfterSaves(it) }
                    pushAll(moved, accountId.takeIf { committed.draftId != null })
                    val scheduled = ComposeResult.Scheduled(sendAt)
                    if (leftDuringSend(opening, false, draft, committed.draftId, moved, scheduled)) return@launch
                    _state.update { it.copy(sending = false, result = scheduled) }
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    if (leftDuringSend(opening, true, draft, committed.draftId, moved)) return@launch
                    movedOff += moved
                    _state.update { it.withFailure(e, scheduledFor = sendAt) }
                    saveAgain()
                }
            }
        }

        /** The message as sent from [accountId], its typed recipients as chips; see [send] for [allowUnencrypted]. */
        private fun ComposeUiState.toDraft(
            accountId: Long,
            allowUnencrypted: Boolean,
        ) = ComposeDraft(
            priority = priority,
            requestReadReceipt = requestReadReceipt,
            accountId = accountId,
            to = to.chips.map { it.text },
            cc = cc.chips.map { it.text },
            bcc = bcc.chips.map { it.text },
            subject = subject,
            bodyText = body,
            inReplyTo = inReplyTo,
            references = references,
            attachments = attachments,
            forwardAttachmentsOf = forwardAttachmentsOf,
            forwardExcluded = forwardExcluded,
            rich = richDoc(),
            identity = identity,
            security = security(allowUnencrypted),
        )

        /** Undo send: queues the message for [delay] seconds and closes; the screen offers Undo meanwhile. */
        private suspend fun sendLater(
            draft: ComposeDraft,
            delay: Int,
            draftId: Long?,
            moved: List<Long>,
            opening: Long,
        ) {
            try {
                // Before the call: the outbox's wait starts inside it, so Undo must not be offered
                // for longer than the message really waits (#679 review).
                val sentAt = clock.now()
                val id = core.enqueueWithDelay(draft, delay, draftId)
                draftId?.let { deleteAfterSaves(it) }
                pushAll(moved, draft.accountId.takeIf { draftId != null })
                val undoable = ComposeResult.Undoable(id, delay, sentAt)
                if (leftDuringSend(opening, false, draft, draftId, moved, undoable)) return
                _state.update { it.copy(sending = false, result = undoable) }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                if (leftDuringSend(opening, true, draft, draftId, moved)) return
                movedOff += moved
                _state.update { it.withFailure(e) }
                saveAgain()
            }
        }

        /**
         * Close or Back: keeps what the user changed as a draft and closes. An untouched message (a reply, a signed
         * new message, a link or share's text) just closes (#1986), and so does an untouched reopened draft, which
         * stays as it was. An emptied draft, or one this opening made of edits since undone, is deleted. Does nothing
         * while sending.
         */
        fun requestClose() {
            stopAdviceWait()
            val s = _state.value
            if (s.sending || s.result != null) return
            // Shared or picked files still being read (#1341 review, #1960): saved now, the draft would have none of
            // them. Each read ends within its timeout, and the last one closes.
            // A second Back while the first still waits (#2041) leaves without them: Back must always work, and the
            // host's notice says the files were not added. They are dropped at once (#2873 review), so what is saved,
            // and whether anything is, is decided without them, a read ending meanwhile is ignored rather than added
            // under a "not added", and a third Back finds nothing to wait for.
            // A save that fails puts them back (#2873 self-review): the person keeps editing with the files coming.
            val dropping = s.readsPending && s.closeWhenRead
            val dropped = if (dropping) s.sharedFiles to s.pickedFiles else null
            if (dropping) {
                readsOverlapped = false
                _state.update {
                    it.copy(closeWhenRead = false, sharedFiles = null, pickedFiles = null, filesLeftOut = true)
                }
                dropCloseNotices()
            } else if (s.readsPending) {
                _state.update { it.copy(closeWhenRead = true) }
                // Each press is answered (#1959): the row may be scrolled out of sight, and a second press changes
                // no state for it to announce.
                notices.post(ComposeNotice.CLOSE_AFTER_FILES)
                return
            }
            saveJob?.cancel()
            // A save still running can hold this one up past the message's end (#1352).
            val generation = saveGeneration
            // Chosen at the press, not after the lock (#2873 self-review).
            val leftOut = _state.value.filesLeftOut
            closing = true
            viewModelScope.launch {
                // Decided under the lock, from the state a save still running leaves (#2002 review): its draftId and
                // draftWritten (#1352), so a reopened draft whose edit was undone meanwhile is put back.
                val saved: Boolean? =
                    saveLock.withLock {
                        if (generation != saveGeneration) return@launch
                        val now = _state.value
                        if (now.worthSaving) {
                            // If it can't be saved, ask before anything typed is lost.
                            saveLocked(generation)
                        } else {
                            now.draftId?.takeIf { now.dropsDraft }?.let {
                                deleteQuietly(it)
                                // Its server copy's delete goes soon too (#1554 review).
                                pushMovedOff(now.fromAccountId)
                            }
                            null
                        }
                    }
                // Ended meanwhile: the state is the next message's.
                if (generation != saveGeneration) return@launch
                closing = false
                val closedResult = if (leftOut) ComposeResult.LeftWithoutFiles(false) else ComposeResult.Closed
                val savedResult = if (leftOut) ComposeResult.LeftWithoutFiles(true) else ComposeResult.SavedDraft
                _state.update {
                    when {
                        // Sent or discarded while a save still running held this one up (#1352).
                        it.sending || it.result != null -> it
                        saved == null -> it.copy(result = closedResult)
                        saved -> it.copy(result = savedResult)
                        // The files this press left out are read again: the person may keep editing (#2873
                        // self-review). Discard drops them with the rest.
                        dropped != null ->
                            it.copy(
                                confirmingDiscard = true,
                                sharedFiles = dropped.first,
                                pickedFiles = dropped.second,
                                filesLeftOut = false,
                            )
                        else -> it.copy(confirmingDiscard = true)
                    }
                }
                // On the server soon, not at some later sync (#1471); autosaves wait for this, so each pause in
                // typing doesn't upload a version. The accounts it moved off too, so their copies go as soon (#1254).
                val closed = _state.value
                if (closed.result == savedResult) pushMovedOff(closed.fromAccountId)
            }
        }

        /** The Discard button: asks first when there is anything to lose. */
        fun requestDiscard() {
            stopAdviceWait()
            // Asking to discard replaces a close that waits (#2041): never both, or the end of a read would save and
            // close under the question.
            cancelCloseWait()
            _state.update { s ->
                when {
                    s.sending -> s
                    // Nothing worth keeping and no draft (#1986): an untouched or emptied reply closes without asking;
                    // one whose send failed asks (#2002 review).
                    s.worthSaving || s.draftId != null -> s.copy(confirmingDiscard = true)
                    else -> s.copy(result = ComposeResult.Closed)
                }
            }
            // Closed at once: a save still running deletes the draft it makes (#1352).
            if (_state.value.result == ComposeResult.Closed) endSaves().forEach(core::uploadDraftsSoon)
        }

        /** Discards the message and its saved draft. */
        fun confirmDiscard() {
            val moved = endSaves()
            // Its screen leaving before the delete ends keeps nothing (#1989 self-review).
            discardedAt = saveGeneration
            val opening = messageGeneration
            val id = _state.value.draftId
            _state.update { it.copy(confirmingDiscard = false) }
            val account = _state.value.fromAccountId
            viewModelScope.launch {
                // Pushed after the delete is queued: the draft may still be on an account it was moving off.
                id?.let { deleteAfterSaves(it) }
                pushAll(moved, account.takeIf { id != null })
                // Left meanwhile: the state is the next message's.
                if (opening == messageGeneration) _state.update { it.copy(result = ComposeResult.Closed) }
            }
        }

        private suspend fun deleteQuietly(id: Long) {
            try {
                core.deleteDraft(id)
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                // An orphaned draft is better than a crash; it shows in the drafts list.
            }
        }

        fun keepEditing() {
            // Keep editing is the person taking the close back (#2041): the end of a read must not close it for them.
            cancelCloseWait()
            _state.update { it.copy(confirmingDiscard = false) }
        }

        /** Clears the message once the screen has handled [ComposeUiState.result], ready for the next one. */
        fun reset() {
            closedSession = startedSession
            // The next message reads the own domains again: Settings may have changed them meanwhile (#3020 review).
            ownDomains.clear()
            startGeneration++
            messageGeneration++
            // A load still running belongs to the old message (#435): stop it, and its end mustn't unlock anything.
            loadJob?.cancel()
            loadGeneration++
            // Nor may a save still running give its draftId to the next one (#1352).
            endSaves().forEach(core::uploadDraftsSoon)
            // Nor may a signature lookup for it land on the next one (#449).
            signatureGeneration++
            signatureToAdd = false
            // Nor its "Send anyway" (#3019).
            attachmentWaivedFor = null
            attachmentCheck?.cancel()
            readsOverlapped = false
            closing = false
            dropCloseNotices()
            _state.update {
                // New revisions, so the body and subject fields drop whatever they still show (#419, #429).
                rememberBody(it.bodyRevision, it.body)
                ComposeUiState(
                    accounts = it.accounts,
                    identities = it.identities,
                    bodyRevision = it.bodyRevision + 1,
                    subjectRevision = it.subjectRevision + 1,
                    // The next message's advice is its own (#529 review).
                    adviceRound = it.adviceRound + 1,
                )
            }
        }

        private fun hasCcBcc(s: ComposeUiState) = !s.cc.isEmpty || !s.bcc.isEmpty

        // Last in the class (rule 122): everything it reads is declared above. With the crypto flag off, nothing is
        // asked (#529).

        /**
         * Each From account's own domains for the outside note (#3020), read once per message: [reset] clears it, as
         * this view model outlives one Compose. Only a read that worked is kept.
         */
        private val ownDomains = mutableMapOf<Long, List<String>>()

        /**
         * Checks the To and Cc chips against the From account's own domains (#3020) whenever either changes: a
         * changed From checks again with its own list. Only finished chips count, not text still being typed.
         */
        private suspend fun refreshOutside(query: OutsideQuery) {
            val account = query.accountId
            val domains =
                if (account == null) {
                    emptyList()
                } else {
                    ownDomains[account] ?: try {
                        core.outsideNoteDomains(account).also { ownDomains[account] = it }
                    } catch (e: CancellationException) {
                        // A newer query took over: its own read follows, and nothing is kept from this one.
                        throw e
                    } catch (_: Exception) {
                        // Unreadable: no note this time, and the next change asks again.
                        emptyList()
                    }
                }
            val outside =
                if (domains.isEmpty() || query.to.isEmpty() && query.cc.isEmpty()) {
                    emptyList()
                } else {
                    try {
                        core.outsideRecipients(domains, query.to, query.cc)
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: Exception) {
                        emptyList()
                    }
                }
            _state.update {
                if (it.outsideQuery() == query) it.copy(outsideRecipients = outside, outsideOf = domains) else it
            }
        }

        init {
            viewModelScope.launch {
                _state.map { it.outsideQuery() }.distinctUntilChanged().collectLatest { refreshOutside(it) }
            }
            if (CryptoUi.enabled) {
                viewModelScope.launch {
                    _state.map { it.keyQuery() }.distinctUntilChanged().collectLatest { refreshAdvice(it) }
                }
            }
        }

        companion object {
            /** A draft is saved this long after the last edit. */
            const val AUTOSAVE_MS = 2_000L

            /** A draft or reply load that hasn't landed by now is given up, so the form unlocks (#435). */
            const val LOAD_TIMEOUT_MS = 30_000L

            /** How long Send waits for the encryption advice of recipients just added (#529) before it gives up. */
            const val ADVICE_WAIT_MS = 30_000L
        }

        private fun ComposeUiState.withFailure(
            e: Throwable,
            scheduledFor: Long? = null,
        ): ComposeUiState {
            val base = copy(sending = false, sendFailed = true)
            if (e !is SendFailure) return base.copy(error = ComposeError.UNEXPECTED)
            return when (e) {
                // Asked in a dialog (#529): nothing went, and nothing goes unencrypted unless the user says so.
                is SendFailure.MissingKeys -> base.copy(missingKeys = MissingKeysPrompt(e.addresses, scheduledFor))
                is SendFailure.InvalidRecipients -> base.markInvalid(e)
                is SendFailure.RecipientsRejected ->
                    base.copy(error = ComposeError.ALL_REJECTED, errorAddresses = e.rejected)
                is SendFailure.Refused ->
                    base.copy(
                        error = if (e.temporary) ComposeError.REFUSED_TEMPORARY else ComposeError.REFUSED_PERMANENT,
                    )
                // With an identity chosen, the refused From is that identity's address, not the account's (#1661).
                is SendFailure.InvalidSender ->
                    base.copy(
                        error = if (identity != null) ComposeError.SENDER_NOT_IDENTITY else ComposeError.INVALID_SENDER,
                    )
                else -> base.copy(error = e.toComposeError())
            }
        }

        /** Marks the chips the core found invalid (normally already marked when they were typed). */
        private fun ComposeUiState.markInvalid(e: SendFailure.InvalidRecipients): ComposeUiState {
            fun mark(
                which: RecipientField,
                field: RecipientFieldState,
            ): RecipientFieldState {
                val bad = e.errors.filter { it.field == which }.associate { it.entry.toInt() to it.problem }
                return field.copy(
                    chips =
                        field.chips.mapIndexed { i, chip ->
                            bad[i]?.let { chip.copy(problem = it) }
                                ?: chip
                        },
                )
            }
            val marked =
                copy(
                    to = mark(RecipientField.TO, to),
                    cc = mark(RecipientField.CC, cc),
                    bcc = mark(RecipientField.BCC, bcc),
                    error = ComposeError.INVALID_RECIPIENTS,
                )
            return marked.copy(showCcBcc = marked.showCcBcc || hasCcBcc(marked))
        }

        private fun editField(
            which: RecipientField,
            takesBackClose: Boolean = true,
            change: (RecipientFieldState) -> RecipientFieldState,
        ) {
            val before = _state.value
            if (before.error == ComposeError.INVALID_RECIPIENTS && before.hasMarkedChip()) bannerHadMarks = true
            _state.update { s ->
                val edited =
                    when (which) {
                        RecipientField.TO -> s.copy(to = change(s.to))
                        RecipientField.CC -> s.copy(cc = change(s.cc))
                        RecipientField.BCC -> {
                            val bcc = change(s.bcc)
                            // A chip the user removed or took back to edit is no longer the identity's: typed in again,
                            // it is the user's own and stays on a switch (#1680 review).
                            val present = bcc.chips.map(::bccKey).toSet()
                            val owned = s.identityBcc intersect present
                            s.copy(
                                bcc = bcc,
                                identityBcc = owned,
                                identityBccRemoved = s.identityBccRemoved || owned != s.identityBcc,
                            )
                        }
                    }
                // The "some addresses aren't valid" banner goes once every address is valid (#1461), rather than at
                // the next Send: chips and anything typed, so a bad chip put back as text keeps it until fixed.
                if (edited.error == ComposeError.INVALID_RECIPIENTS && bannerHadMarks && edited.allAddressesValid()) {
                    edited.copy(error = null, errorAddresses = emptyList())
                } else {
                    edited
                }
            }
            // Only a change takes back a waiting close (#2873 review): a blank address committed as focus leaves the
            // field changes nothing, and must not keep Compose open after the close the person asked for.
            if (takesBackClose && _state.value.field(which) != before.field(which)) cancelCloseWait()
            if (_state.value.error != ComposeError.INVALID_RECIPIENTS) bannerHadMarks = false
            scheduleSave()
        }

        private fun RecipientFieldState.committed(): RecipientFieldState {
            if (input.isBlank()) return copy(input = "", inputValid = false)
            val parsed = parse(input, whole = true) ?: return this
            return withChips(parsed.entries.map { it.toChip() }).copy(input = "", inputValid = false)
        }

        /**
         * [added] after the chips already here, without an address the field already has (#1445): typed twice,
         * typed then picked, or twice in one paste. Addresses compare ignoring case, local part included: RFC 5321
         * §2.4 lets a server tell them apart, but in practice none does, and a re-typed capital is far likelier than
         * two mailboxes that differ only by case. A chip with a problem is always kept, so the person sees what
         * they typed.
         */
        private fun RecipientFieldState.withChips(added: List<RecipientChip>): RecipientFieldState {
            val seen = chips.filter { it.isValid }.mapTo(mutableSetOf()) { it.email.lowercase() }
            val kept = added.filter { !it.isValid || it.email.isBlank() || seen.add(it.email.lowercase()) }
            return copy(chips = chips + kept)
        }

        private fun isValidInput(text: String): Boolean {
            if (text.isBlank()) return false
            val entries = parse(text, whole = true)?.entries ?: return false
            return entries.isNotEmpty() && entries.all { it.problem == null }
        }

        /** The core never throws here; `null` only guards against a broken native library. */
        private fun parse(
            text: String,
            whole: Boolean,
        ) = runCatching { core.parseRecipients(text, whole) }.getOrNull()
    }

private fun RecipientEntry.toChip() = RecipientChip(text = text, name = name, email = email, problem = problem)

/** The chip as its bare address (#2273), or unchanged when it has none to show. */
private fun RecipientChip.addressOnly() = if (email.isBlank()) this else copy(text = email, name = "")

internal fun SendFailure.toComposeError(): ComposeError =
    when (this) {
        is SendFailure.InvalidRecipients -> ComposeError.INVALID_RECIPIENTS
        is SendFailure.NoRecipients -> ComposeError.NO_RECIPIENTS
        is SendFailure.TooManyRecipients -> ComposeError.TOO_MANY_RECIPIENTS
        is SendFailure.TooLarge -> ComposeError.TOO_LARGE
        is SendFailure.AccountNotFound -> ComposeError.ACCOUNT_NOT_FOUND
        is SendFailure.InvalidSender -> ComposeError.INVALID_SENDER
        is SendFailure.MissingCredentials -> ComposeError.MISSING_CREDENTIALS
        is SendFailure.NoServer -> ComposeError.NO_SERVER
        is SendFailure.SignInAgain -> ComposeError.SIGN_IN_AGAIN
        is SendFailure.AppPasswordRequired -> ComposeError.APP_PASSWORD_REQUIRED
        // Secure storage locked for now (#1601): compose sends through the outbox, which keeps such a send queued
        // and says why (`SendResult.queuedReason`, shown as QueuedLocked: #1875, #2928), so it never fails with
        // this; the storage words are the closest if it ever does.
        is SendFailure.Storage, is SendFailure.SecretsUnavailable -> ComposeError.STORAGE
        is SendFailure.CannotConnect -> ComposeError.CANNOT_CONNECT
        is SendFailure.TlsFailure -> ComposeError.TLS
        is SendFailure.StartTlsNotOffered -> ComposeError.STARTTLS_NOT_OFFERED
        is SendFailure.AuthFailed -> ComposeError.AUTH
        is SendFailure.Timeout -> ComposeError.TIMEOUT
        is SendFailure.RecipientsRejected -> ComposeError.ALL_REJECTED
        is SendFailure.Refused -> if (temporary) ComposeError.REFUSED_TEMPORARY else ComposeError.REFUSED_PERMANENT
        is SendFailure.Internal, is SendFailure.NotReady -> ComposeError.UNEXPECTED
        // OpenPGP send (#529): compose asks about missing keys in a dialog (withFailure); anywhere else, the closest
        // words are that encryption couldn't be done.
        is SendFailure.MissingKeys -> ComposeError.UNEXPECTED
        is SendFailure.NoOwnKey -> ComposeError.NO_OWN_KEY
        is SendFailure.KeyUnavailable -> ComposeError.KEY_UNAVAILABLE
        // Signing from an identity alias (#1677), with words that point only at the From picker, the one control
        // compose has for it.
        is SendFailure.NoKeyForAlias -> ComposeError.NO_KEY_FOR_ALIAS
    }

/** Most recipient suggestions shown at once. */
private const val MAX_SUGGESTIONS = 8

/** Many providers refuse messages over this size (M2-04). */
const val ATTACHMENT_WARNING_BYTES = 25_000_000L

/**
 * Whether the attached files add up to more than [ATTACHMENT_WARNING_BYTES], counting the forwarded files that go
 * along (#1349).
 */
val ComposeUiState.attachmentsTooLarge: Boolean
    get() =
        attachments.sumOf { it.bytes.size.toLong() } + keptForwarded.sumOf { it.size.toLong() } >
            ATTACHMENT_WARNING_BYTES

/** The rich version of the body to send, or null for plain text (none needed, or plain chosen). */
fun ComposeUiState.richDoc(): app.mailcrane.core.RichDoc? =
    if (plainTextOnly || !hasFormatting(body, bodyStyles)) null else toRichDoc(body, bodyStyles)

/** How many recent body revisions [ComposeViewModel] keeps for late field edits. */
private const val KEPT_REVISIONS = 16

/** A late edit moved onto newer text: the result, and where the cursor goes (right after the edit). */
internal data class Rebased(
    val text: String,
    val cursor: Int,
)

/**
 * Moves the field's edit of [base] (giving [mine]) onto [theirs], the body after an outside change (#419). The
 * edit is the one span where [base] and [mine] differ (common prefix and suffix). It goes back in at the same
 * place, found from the unchanged text before it, or else after it, and only when that anchor still reads the
 * same in [theirs]. An empty anchor counts only when [base] was empty: typing before a signature arrives keeps
 * both, but a body cleared from outside (a reset) isn't refilled by a stray late keystroke. An edit that replaced
 * all of [base] (select all, then type or paste) replaces the span of [theirs] that still reads as [base]. Null
 * when the edit can't be placed.
 */
internal fun rebaseEdit(
    base: String,
    mine: String,
    theirs: String,
): Rebased? {
    if (mine == base) return Rebased(theirs, theirs.length)
    var prefix = 0
    val shortest = minOf(base.length, mine.length)
    while (prefix < shortest && base[prefix] == mine[prefix]) prefix++
    var suffix = 0
    while (suffix < shortest - prefix &&
        base[base.length - 1 - suffix] == mine[mine.length - 1 - suffix]
    ) {
        suffix++
    }
    val removed = base.substring(prefix, base.length - suffix)
    val inserted = mine.substring(prefix, mine.length - suffix)
    val before = base.substring(0, prefix)
    val after = base.substring(base.length - suffix)

    // `inserted` replaces `removed` at `at` in theirs.
    fun place(at: Int) =
        Rebased(theirs.substring(0, at) + inserted + theirs.substring(at + removed.length), at + inserted.length)

    val anchorOk = { anchor: String -> anchor.isNotEmpty() || base.isEmpty() }
    if (anchorOk(before) && theirs.startsWith(before) && theirs.startsWith(removed, before.length)) {
        return place(before.length)
    }
    val end = theirs.length - after.length - removed.length
    if (anchorOk(after) && end >= 0 && theirs.endsWith(after) && theirs.startsWith(removed, end)) {
        return place(end)
    }
    // An edit at the very end, with text added in front of it ("H" typed on, "• " put before it).
    if (before.isNotEmpty() && after.isEmpty() && theirs.endsWith(before + removed)) {
        return place(theirs.length - removed.length)
    }
    // An edit at the very start, with text added after it (a signature below).
    if (after.isNotEmpty() && before.isEmpty() && theirs.startsWith(removed + after)) {
        return place(0)
    }
    // All of base replaced (select all, then type or paste): replace it where theirs still has it.
    if (before.isEmpty() && after.isEmpty() && base.isNotEmpty()) {
        val at = theirs.indexOf(base)
        if (at >= 0) return place(at)
    }
    return null
}

/** Every recipient field holds only valid addresses (#1461). */
private fun ComposeUiState.allAddressesValid(): Boolean = to.allValid && cc.allValid && bcc.allValid

/**
 * The first To or Cc entry that keeps the draft on this device (#2574), as the field shows it: a chip with a problem.
 * The core won't upload a copy without it, so the user is told which one to fix. Not text still being typed: every
 * address is half-typed on its way, and leaving the field makes the text a chip, which then counts (#2609 review).
 * Not a chip that's only one too many: on its own it parses, and the core takes each entry on its own. Bcc is never
 * in the server copy, so it holds nothing back.
 */
internal fun ComposeUiState.unsyncedRecipient(): String? = listOf(to, cc).firstNotNullOfOrNull { it.firstUnparsed() }

/**
 * The first Bcc entry that isn't a valid address (#2619), as its chip shows it. The draft still syncs, since its
 * server copy never carries Bcc, so the user is told only that the entry isn't valid. `null` while a To or Cc entry
 * holds the draft back: then that line shows instead, and only one line is shown.
 */
internal fun ComposeUiState.invalidBccRecipient(): String? =
    if (unsyncedRecipient() !=
        null
    ) {
        null
    } else {
        bcc.firstUnparsed()
    }

/** A chip that doesn't parse: not one that's only one too many, which parses on its own. */
private fun RecipientFieldState.firstUnparsed(): String? =
    chips.firstOrNull { !it.isValid && it.problem != RecipientProblem.TOO_MANY }?.label

/** Some chip shows a problem, so the banner points at something to fix. */
private fun ComposeUiState.hasMarkedChip(): Boolean = (to.chips + cc.chips + bcc.chips).any { !it.isValid }
