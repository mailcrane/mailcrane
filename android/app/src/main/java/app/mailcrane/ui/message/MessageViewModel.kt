package app.mailcrane.ui.message

import androidx.lifecycle.SavedStateHandle
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.core.ActionFailure
import app.mailcrane.core.AttachmentInfo
import app.mailcrane.core.BlockCandidate
import app.mailcrane.core.BlockChoice
import app.mailcrane.core.BlockFailure
import app.mailcrane.core.BulkSelection
import app.mailcrane.core.ColourFlag
import app.mailcrane.core.CoreEvent
import app.mailcrane.core.InlinePart
import app.mailcrane.core.LinkCheck
import app.mailcrane.core.LinkChecker
import app.mailcrane.core.LinkCleaner
import app.mailcrane.core.LinkWarning
import app.mailcrane.core.MessageAction
import app.mailcrane.core.MessageBody
import app.mailcrane.core.MessageCore
import app.mailcrane.core.MessageDetail
import app.mailcrane.core.OneClickResult
import app.mailcrane.core.PrintLabels
import app.mailcrane.core.SenderTrustChanges
import app.mailcrane.core.SnoozeFailure
import app.mailcrane.core.SnoozeInfo
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.core.SyncFailure
import app.mailcrane.core.TrustKind
import app.mailcrane.core.TrustedImagesFailure
import app.mailcrane.core.UNDO_WINDOW_MS
import app.mailcrane.core.UnsubscribeFailure
import app.mailcrane.core.UnsubscribeInfo
import app.mailcrane.security.AppLock
import app.mailcrane.settings.AppSettings
import app.mailcrane.settings.MARK_READ_DELAY_MS
import app.mailcrane.settings.MarkReadMode
import app.mailcrane.settings.SwipeAction
import app.mailcrane.ui.components.PendingEvents
import app.mailcrane.ui.components.UndoClock
import app.mailcrane.ui.components.undoTimeLeft
import app.mailcrane.ui.compose.ComposePrefill
import app.mailcrane.ui.messagelist.UndoHandOff
import app.mailcrane.ui.messagelist.UndoOffer
import app.mailcrane.ui.messagelist.blockRefusalText
import app.mailcrane.ui.messagelist.blockedUndo
import app.mailcrane.work.FolderRefresher
import app.mailcrane.work.SnoozeWakeSchedule
import dagger.assisted.Assisted
import dagger.assisted.AssistedFactory
import dagger.assisted.AssistedInject
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.getAndUpdate
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference

/** One-off things the message screen does after an action. */
sealed interface MessageEffect {
    /**
     * Whether acting on it twice would be wrong (it navigates, or opens compose or another app), so the screen acts
     * on it exactly once; a snackbar is shown again rather than lost if a rotation cuts it short (#1149).
     */
    val onlyOnce: Boolean
        get() =
            this !is ActionRefused &&
                this !is Unsubscribed &&
                this !is AttachmentCantOpen &&
                this !is TrustFailed &&
                this !is AttachmentNeedsUnlock &&
                this !is StillLocked &&
                this !is ScreenLockMissing &&
                this !is AttachmentKeysUnavailable &&
                this !is UnlockBusy &&
                this !is AttachmentSaved &&
                this !is AttachmentNotSaved &&
                this !is BlockRefused

    /** The message was marked unread or snoozed: close it. */
    data object Close : MessageEffect

    /**
     * The message was archived, deleted or moved out of the folder. The screen shows what "After deleting
     * or moving" says (M4-15): the next or previous message, or the list. [messageId] is the one acted on:
     * the copy, after following a move (#1025).
     */
    data class Left(
        val messageId: Long,
    ) : MessageEffect

    /** The action couldn't be applied; nothing changed. */
    data class ActionRefused(
        val reason: ActionRefusal,
    ) : MessageEffect

    /** The sender couldn't be blocked (#3025): [text] says why, a string resource; nothing changed. */
    data class BlockRefused(
        val text: Int,
    ) : MessageEffect

    /** Open compose with an unsubscribe email for the user to send. */
    data class ComposeUnsubscribe(
        val prefill: ComposePrefill,
    ) : MessageEffect

    /** Open the sender's unsubscribe page in the browser (the user already confirmed). */
    data class OpenUnsubscribePage(
        val url: String,
    ) : MessageEffect

    /** Open [url] (a link the user chose to open, or that needed no confirmation). */
    data class OpenLink(
        val url: String,
    ) : MessageEffect

    /**
     * The one-click unsubscribe request finished with [outcome] (#3161). [hasOtherWay]: one-click was dropped and the
     * message still offers an email or a web page, which the next tap on Unsubscribe uses; false while the next tap
     * tries one-click again, or when no button is left.
     */
    data class Unsubscribed(
        val outcome: OneClickOutcome,
        val hasOtherWay: Boolean = false,
    ) : MessageEffect

    /** Open the saved attachment [file] in another app: it needed no check, or the user said Open (#1264). */
    data class OpenAttachment(
        val file: java.io.File,
        val mimeType: String,
    ) : MessageEffect

    /** The attachment couldn't be saved for opening. */
    data object AttachmentCantOpen : MessageEffect

    /**
     * The attachment opens only after the screen lock (#2764): the user cancelled the prompt, or another prompt was
     * up (the body's Unlock, a Save as).
     */
    data object AttachmentNeedsUnlock : MessageEffect

    /**
     * The key still asked for the screen lock after a successful unlock and the one retry (#2764): before Android 11 a
     * face or fingerprint doesn't open it, so the screen says to use the PIN, pattern or password.
     */
    data object StillLocked : MessageEffect

    /** The screen lock was needed, but the device has none set up (#2764): the screen says to set one up. */
    data object ScreenLockMissing : MessageEffect

    /**
     * The secret keys that open the message can't be unlocked on this device any more (#2777 QA): clearing the screen
     * lock invalidated the key that wrapped them, for good. Setting a lock again doesn't bring them back, so the screen
     * says what does: remove them, then create or import a key again.
     */
    data object AttachmentKeysUnavailable : MessageEffect

    /**
     * A tap asked for the screen lock while another message's prompt was up (#2777 review): it isn't shown, and the
     * screen says to finish the other one first.
     */
    data object UnlockBusy : MessageEffect

    /** Save as copied the attachment into the document the user picked (#2764). */
    data object AttachmentSaved : MessageEffect

    /**
     * Save as wrote nothing, for [reason] (#2764); the view model removed the empty document the picker made, so
     * nothing claims to be the attachment.
     */
    data class AttachmentNotSaved(
        val reason: SaveRefusal,
    ) : MessageEffect

    /** "Always show images" couldn't be saved (#555); the sender still asks. */
    data object TrustFailed : MessageEffect

    /** Open the share sheet with the message's [subject] and plain [text], as the core gave them (#1407). */
    data class Share(
        val subject: String,
        val text: String,
    ) : MessageEffect

    /**
     * Print [document], the core's print document (#1407), in a job named after [subject]. [allowRemote] is what the
     * reader allowed when it was asked for (one-off or a trusted sender), so the print loads the same images the
     * reader shows. [inlineParts] are message [messageId]'s `cid:` images as read then, so leaving the message
     * while the print loads doesn't blank them; [generation] is the reader's visit Print was tapped in, which an
     * image read alone must still be in (see [MessageViewModel.printInlinePart]).
     */
    data class Print(
        val document: String,
        val subject: String,
        val allowRemote: Boolean,
        val messageId: Long,
        val inlineParts: Map<String, InlinePart?>?,
        val generation: Int = 0,
    ) : MessageEffect
}

/** Why Save as wrote nothing (#2764). */
enum class SaveRefusal {
    /** The core couldn't write it: today's "Couldn't save" text. */
    FAILED,

    /** The screen lock was cancelled, or another prompt was up. */
    NEEDS_UNLOCK,

    /** The screen lock was needed and the device has none. */
    NO_SCREEN_LOCK,

    /** The secret keys can't be unlocked on this device any more (`AttachmentFailure.KeysUnavailable`, #2777 QA). */
    KEYS_UNAVAILABLE,
}

/** What writing an attachment gave (#2764). */
sealed interface AttachmentResult {
    data class Written(
        val file: java.io.File,
    ) : AttachmentResult

    /** The part is encrypted and its key opens only after the screen lock (`AttachmentFailure.AuthenticationRequired`). */
    data object NeedsUnlock : AttachmentResult

    /** The part is encrypted and its secret keys are lost on this device (`AttachmentFailure.KeysUnavailable`). */
    data object KeysUnavailable : AttachmentResult

    /** Anything else: not found, a storage error, or a close deleting the copy as it was written. */
    data object Failed : AttachmentResult
}

/**
 * The document Save as's picker made (#2764). The view model copies into it, and removes it when nothing was written,
 * whether the save failed, the prompt was cancelled or the screen was left meanwhile.
 */
interface SaveTarget {
    /** Copies [file] into the document: false if that failed. */
    suspend fun copy(file: java.io.File): Boolean

    /** Deletes the document, best effort. */
    suspend fun remove()

    /** The screen lock closed with no answer: the user was told so, though a late one may still copy or remove (#2958). */
    fun promptClosed() {}
}

/** What a screen-lock prompt is for, retried once when it succeeds (#2764). */
sealed interface UnlockPurpose {
    data class Open(
        val attachment: AttachmentInfo,
        val dir: java.io.File,
    ) : UnlockPurpose

    data class Save(
        val attachment: AttachmentInfo,
        val dir: java.io.File,
        val target: SaveTarget,
    ) : UnlockPurpose

    /** The message's body: [CannotDecryptReason.AUTHENTICATION_REQUIRED][app.mailcrane.core.CannotDecryptReason]'s Unlock. */
    data object Body : UnlockPurpose
}

/**
 * A screen-lock prompt the screen shows once (#2764). [seq] tells a late answer from a prompt shown before the screen
 * was left from the current one's; [MessageViewModel.firstShow] tells a re-created screen it was shown already.
 */
data class UnlockRequest(
    val seq: Long,
    val purpose: UnlockPurpose,
)

/**
 * An attachment saved for the "Open this file?" check, waiting for the user's answer (#1264). [senderName] is
 * the name the sender gave it, which can differ from the saved [file]'s. After process death the dialog is gone
 * and the copy stays for `clearOldAttachments` (24 hours): accepted.
 */
data class PendingOpen(
    val file: java.io.File,
    val senderName: String,
    val mimeType: String,
)

/** A tapped link waiting for the user to confirm it (M5-07). [url] is already cleaned. */
data class LinkPreview(
    val url: String,
    val check: LinkCheck,
) {
    /** Over [MAX_WEB_LINK_CHARS]: shown cut, with no Open or Copy (#3127). */
    val tooLong: Boolean get() = tooLongToOpen(url)

    /**
     * Holds a character the preview drops ([dropLinkStops]: a bidi control or an invisible character), so the URL shown
     * isn't quite the one Open goes to (#3159). ZWNJ and ZWJ don't count: they're ordinary text. Nor do the tags of a
     * flag such as Scotland's.
     */
    val hiddenChars: Boolean = holdsLinkStops(url)
}

/** How "Unsubscribe" will work for a message, best first (M4-10). */
enum class UnsubscribeMethod {
    /** Mailcrane tells the sender's server directly (RFC 8058). */
    ONE_CLICK,

    /** Mailcrane prepares an email for the user to send. */
    EMAIL,

    /** The sender's page opens in the browser. */
    WEB,
}

/**
 * The method used for [info], or null if it offers nothing. [canEmail]: the message's account can send (#3162); when
 * it can't, the sender's page is used if there is one, else the email is prepared in compose as before.
 */
fun unsubscribeMethod(
    info: UnsubscribeInfo,
    canEmail: Boolean = true,
): UnsubscribeMethod? =
    when {
        info.oneClick -> UnsubscribeMethod.ONE_CLICK
        info.mailto != null && (canEmail || info.webUrl == null) -> UnsubscribeMethod.EMAIL
        info.webUrl != null -> UnsubscribeMethod.WEB
        else -> null
    }

/** How a one-click unsubscribe request ended (#3161), as the screen says it. */
sealed interface OneClickOutcome {
    /** The sender's server confirmed it (a 2xx). */
    data object Confirmed : OneClickOutcome

    /** The sender's server answered with a redirect, not followed: sent, but not confirmed. */
    data object Redirected : OneClickOutcome

    /** No connection to the sender's server: one-click is offered again. */
    data object Network : OneClickOutcome

    /** The sender's server didn't answer in time: one-click is offered again. */
    data object Timeout : OneClickOutcome

    /** The sender's server's certificate wasn't trusted, so nothing was sent. */
    data object Certificate : OneClickOutcome

    /** The sender's server refused it with this HTTP status. */
    data class Refused(
        val status: Int,
    ) : OneClickOutcome

    /** Nothing was sent: one-click isn't offered any more, or the message couldn't be read. */
    data object Failed : OneClickOutcome

    /**
     * One-click may be offered again on the next tap: the failure may pass. Only up to [ONE_CLICK_TRIES] in a row
     * when the message has another way (#3181 review): a host that's gone looks just like being offline.
     */
    val retries: Boolean get() = this == Network || this == Timeout
}

/**
 * How many one-click requests in a row may end with no connection or no answer before the message's email or web
 * page is used instead (#3181 review). Each tap is one request; a message with no other way keeps one-click.
 */
internal const val ONE_CLICK_TRIES = 2

/** What [failure] means for the screen. */
internal fun oneClickOutcomeOf(failure: UnsubscribeFailure): OneClickOutcome =
    when (failure) {
        is UnsubscribeFailure.Network -> OneClickOutcome.Network
        is UnsubscribeFailure.Timeout -> OneClickOutcome.Timeout
        is UnsubscribeFailure.Certificate -> OneClickOutcome.Certificate
        is UnsubscribeFailure.Refused -> OneClickOutcome.Refused(failure.status.toInt())
        is UnsubscribeFailure.NotOffered, is UnsubscribeFailure.Storage -> OneClickOutcome.Failed
    }

/** Why an action couldn't be applied, in terms the screen can explain. */
enum class ActionRefusal {
    /** The account has no Archive folder. */
    NO_ARCHIVE_FOLDER,

    /** The message is already in Archive, or Gmail's All Mail (#579). */
    ALREADY_ARCHIVED,

    /** The message has no Message-ID, so it can't be snoozed. */
    CANNOT_SNOOZE,

    /** The message is coming back from snooze right now: snooze it again once it has (#431). */
    WAKING,

    /** The message is coming back from snooze right now: move, archive or delete it once it has (#504). */
    LEAVING_WHILE_WAKING,

    /** The message or folder is gone, or the database failed. */
    FAILED,
}

sealed interface MessageState {
    /** Reading the message, or downloading its body. */
    data object Loading : MessageState

    data class Ready(
        val message: MessageDetail,
        /** The user asked to load remote images for this message. */
        val remoteAllowed: Boolean,
        /** How the message can be unsubscribed from (M4-10), if at all. */
        val unsubscribe: UnsubscribeInfo? = null,
        /** A one-click unsubscribe request is running. */
        val unsubscribing: Boolean = false,
        /** The message's snooze, if it is snoozed (M4-06). */
        val snooze: SnoozeInfo? = null,
        /**
         * Counts the times the body's page must load again with the same HTML: a card back on screen asked for its
         * inline images while the message was still closed (#1612 QA).
         */
        val pageLoad: Int = 0,
        /**
         * A conversation card not yet on screen enough to count as seen on this visit (#2225): it loads once its header
         * peeks in (#2220), but a trusted sender's remote images wait until it's seen, so a tracking pixel never says
         * it was opened before the user saw it. The full reader never holds them.
         */
        val remoteHeld: Boolean = false,
    ) : MessageState {
        /**
         * Whether the web view loads remote images: the user asked for this message, or the sender is trusted (#555),
         * which the core rendered the body for already, and the card is seen ([remoteHeld], #2225).
         */
        val remoteShown: Boolean get() = remoteAllowed || (message.imagesAllowed && !remoteHeld)

        /**
         * Whether to offer "Show images". A trusted sender's body comes with nothing blocked, so it's never offered
         * there.
         */
        val showRemoteBanner: Boolean
            get() = !remoteAllowed && (message.body as? MessageBody.Html)?.remoteBlocked?.let { it > 0u } == true
    }

    data class Failed(
        val kind: SyncErrorKind,
        /**
         * With [SyncErrorKind.MESSAGE_MOVED], [SyncErrorKind.MESSAGE_IN_TRASH] or [SyncErrorKind.MESSAGE_IN_SPAM]:
         * the folder it's in now, which the screen names and offers to open (#979).
         */
        val movedTo: Long? = null,
        /**
         * With [movedTo]: the account of the message whose follow failed (#1856), whose folder [movedTo] is. It may not
         * be the screen's (a search of every account, All inboxes), so the notice looks the folder up there and "Go
         * to" opens it there. Null where there is no [movedTo] to name, or the message has no account yet.
         */
        val account: Long? = null,
    ) : MessageState
}

/** How long where a follow found a message is kept for the screen's return (#1120, #1133 review). */
internal const val WHERE_IT_WENT_MS = 10 * 60 * 1000L

/**
 * How long a screen-lock prompt that never took the focus keeps the app lock held off with no answer (#2777 review):
 * long enough for one that shows late to be answered, and not for good.
 */
internal const val PROMPT_UNSEEN_PAUSE_MS = 60_000L

/**
 * One open message. Downloads the body if it isn't stored yet, marks the message as read as the
 * "Mark as read" setting says (M4-15), and re-reads it with remote images allowed when the user asks, for this message only.
 */
@HiltViewModel(assistedFactory = MessageViewModel.Factory::class)
class MessageViewModel
    @AssistedInject
    constructor(
        private val core: MessageCore,
        private val settings: AppSettings,
        private val linkCleaner: LinkCleaner,
        private val linkChecker: LinkChecker,
        private val senderTrust: SenderTrustChanges,
        private val clock: UndoClock,
        private val handOff: UndoHandOff,
        private val folderRefresher: FolderRefresher,
        private val snoozeWakes: SnoozeWakeSchedule,
        /** Kept unlocked while the screen-lock prompt is up (#2764), as the key settings do. */
        val appLock: AppLock,
        private val saved: SavedStateHandle,
        @Assisted private val openedId: Long,
        /**
         * A conversation card's (#2220): it loads once any part of it is on screen, but "Mark as read: On open"
         * waits for [onShownEnough], so a card whose header alone peeks in is never marked read (#1383). The full
         * reader marks on open as before.
         */
        @Assisted private val markWhenShown: Boolean,
    ) : ViewModel() {
        // Where a follow found the opened message (#1120): the copy it opened, or where it went. Kept in the
        // saved state, and shown at once when the screen comes back (a rotation, a theme or font change, a
        // re-created view model). It stands only where the core can't say anything new: once the gone
        // original's stale row is dropped (#1026), the core answers MESSAGE_GONE for it. While the row is there,
        // a follow searches again and its answer replaces it, a "found nothing" included. It lasts
        // [WHERE_IT_WENT_MS], so it never outlives what it describes for long. Keyed by the opened id.
        private val copyKey = "follow-$openedId-copy"
        private val kindKey = "follow-$openedId-kind"
        private val movedToKey = "follow-$openedId-movedTo"
        private val atKey = "follow-$openedId-at"
        private val accountKey = "follow-$openedId-account"
        private val quoteKey = "quote-shown-$openedId"
        private val plainShownKey = "plain-shown-$openedId"
        private val blockSheetKey = "block-sheet-$openedId"

        /** Forgets where it went: the message opened, or a follow said something new. */
        private fun forgetWhereItWent() {
            saved.remove<String>(kindKey)
            saved.remove<Long>(movedToKey)
            saved.remove<Long>(accountKey)
            saved.remove<Long>(atKey)
        }

        private fun keepWhereItWent(
            kind: SyncErrorKind,
            movedTo: Long,
            account: Long?,
        ) {
            saved[kindKey] = kind.name
            saved[movedToKey] = movedTo
            if (account != null) saved[accountKey] = account else saved.remove<Long>(accountKey)
            saved[atKey] = clock.now()
        }

        /** The saved failure of a follow, when it found where the message went, within [WHERE_IT_WENT_MS]. */
        private fun savedFailure(): MessageState.Failed? {
            val at = saved.get<Long>(atKey)
            // Older than its lifetime, or from before a reboot (the clock started again): forgotten.
            if (at == null || clock.now() - at !in 0..WHERE_IT_WENT_MS) {
                forgetWhereItWent()
                return null
            }
            val kind = saved.get<String>(kindKey)?.let { name -> SyncErrorKind.entries.firstOrNull { it.name == name } }
            return kind?.let { MessageState.Failed(it, saved.get<Long>(movedToKey), saved.get<Long>(accountKey)) }
        }

        /**
         * The message shown: the one opened, or where it moved to (#748). Volatile: the web view's thread reads
         * it for inline images (#962 self-review).
         */
        @Volatile
        private var messageId: Long = saved.get<Long>(copyKey) ?: openedId
            set(value) {
                field = value
                _shownId.value = value
            }

        private val _shownId = MutableStateFlow(messageId)

        /** The message shown: the one opened until a move is followed, then the copy (#1025). */
        val shownId: StateFlow<Long> = _shownId.asStateFlow()

        // This screen's folder of decrypted attachments (#526): its own, so closing it never deletes a
        // file another open copy of the message is showing. A new name after each close.
        @Volatile private var decryptedFolderName =
            java.util.UUID
                .randomUUID()
                .toString()

        @Volatile private var decryptedDir: java.io.File? = null

        @AssistedFactory
        interface Factory {
            fun create(
                messageId: Long,
                markWhenShown: Boolean,
            ): MessageViewModel
        }

        /**
         * The message whose quoted text is shown (#1376), or null. Held here and not in the composition: in
         * landscape the two-pane layout composes the reader beside the list, in another place, where remembered
         * state starts afresh (#1603 QA). Saved, so it outlives the process too.
         */
        val quoteShownFor: StateFlow<Long?> = saved.getStateFlow<Long?>(quoteKey, null)

        /** The reader's save waiting for the save-as picker's answer, held here for the same reason (#1871 review). */
        internal val waitingSave = WaitingSave(saved, "save-as-message-$openedId")

        /** Shows the quoted text of message [id], or folds it again if shown. */
        fun toggleQuote(id: Long) {
            saved[quoteKey] = if (saved.get<Long>(quoteKey) == id) null else id
        }

        /**
         * How much of a huge plain body is shown (#2250 QA): held here, as [quoteShownFor] is, so "Show the rest"
         * outlives a rotation, which reads the message again through the loading state. Saved as a LongArray.
         */
        val plainShown: StateFlow<LongArray?> = saved.getStateFlow<LongArray?>(plainShownKey, null)

        /** Shows another page of message [id]'s plain body, or of its [quoted] part. */
        fun showMorePlain(
            id: Long,
            quoted: Boolean,
        ) {
            saved[plainShownKey] = PlainShown.from(saved.get<LongArray>(plainShownKey)).more(id, quoted).toLongArray()
        }

        private val _state = MutableStateFlow<MessageState>(MessageState.Loading)
        val state: StateFlow<MessageState> = _state.asStateFlow()

        /**
         * "Mark as read" (M4-15). The screen runs the delay for [MarkReadMode.AFTER_DELAY]. Null until the setting
         * is read, so nothing follows the default instead of the user's choice on a cold start (#654); opening
         * reads it itself.
         */
        val markReadMode: StateFlow<MarkReadMode?> =
            settings.markReadMode.stateIn(viewModelScope, SharingStarted.Eagerly, null)

        private val _linkPreview = MutableStateFlow<LinkPreview?>(null)

        /** The link waiting for the user's confirmation, if any. */
        val linkPreview: StateFlow<LinkPreview?> = _linkPreview.asStateFlow()

        /** Closing the screen, or explaining a refused action; held until the screen has acted on it (#1149). */
        val effects = PendingEvents<MessageEffect>()

        private val _pendingOpen = MutableStateFlow<PendingOpen?>(null)

        /** The saved attachment waiting for the user's yes or no in the "Open this file?" dialog (#1264). */
        val pendingOpen: StateFlow<PendingOpen?> = _pendingOpen.asStateFlow()

        /** A tap's save and check are running: another tap meanwhile is ignored (#1264). */
        private val openingAttachment = AtomicBoolean(false)

        /** Counts the times the screen was left for good, so a save under way then can tell (#1547 review). */
        private val openGeneration = AtomicInteger()

        private val _unlock = MutableStateFlow<UnlockRequest?>(null)

        /**
         * The screen-lock prompt to show (#2764): an encrypted attachment or body whose key opens only after it. Kept
         * here, so a rotation shows it once and keeps its retry; leaving the screen drops it.
         */
        val unlock: StateFlow<UnlockRequest?> = _unlock.asStateFlow()

        private val unlockSeq = AtomicLong()

        // The last prompt the screen showed: a re-created screen (a rotation) listens for its answer instead of
        // prompting again. Here, not in the screen's saved state: after process death the request is gone too.
        private val unlockShown = AtomicLong()

        // A prompt the screen counted as closed with no answer ([unlockClosed]): its real answer may still come, and
        // until it does, or can't any more, a Save as's document stays (#2777 review).
        private val unanswered = AtomicReference<UnlockRequest?>(null)

        // The prompt that holds the app lock off ([promptShown]), until its first answer, its close, a newer prompt,
        // [PROMPT_UNSEEN_PAUSE_MS] or the screen leaving ends it once (#2777 review). A late answer can't end the
        // pause twice; the app lock counts it with other cards' ([AppLock.holdFor]).
        private val paused = AtomicReference<Pause?>(null)

        private class Pause(
            val seq: Long,
        )

        /** The prompt holding the app lock off, or 0: for tests. */
        internal val pauseHolder: Long get() = paused.get()?.seq ?: 0L

        // The body's Unlock succeeded and its read is under way: a body still locked after it says so (#2764 review).
        private val bodyUnlocked =
            java.util.concurrent.atomic
                .AtomicBoolean(false)

        private var remoteAllowed = false
        private var markedRead = false
        private var shown = false

        /**
         * Whether [onShown] was called yet (#2220 review): a conversation card makes that first call as soon as it's
         * on, before it can leave, so a card loaded while only its header showed still reads again when it comes back.
         */
        val firstShowDone: Boolean
            get() = shown

        /** Whether "On open" may mark it read: at once in the reader, once [onShownEnough] in a conversation (#2220). */
        private var seenEnough = !markWhenShown

        /**
         * Whether a trusted sender's remote images may load (#2225): always in the reader; in a conversation, once
         * [onShownEnough] on each visit, so a card that left and peeks in again holds them again ([onHidden]).
         */
        private var imagesSeen = !markWhenShown

        /**
         * [onShownEnough] came while the card loaded (#2311 review): only its header showed, so it counts as seen only
         * once its body is published ([seenOnceLoaded]). A load that fails ([showFailed]), or the card leaving, drops
         * it.
         */
        private var seenWhileLoading = false
        private var loading: Job? = null

        /** A link tap waiting for the link settings to be read (#696). */
        private var linkTap: Job? = null

        /**
         * The screen shows this message (again). The view model outlives the screen (it is kept per message
         * in the Activity), so a message marked unread since, for example by a swipe in the list, would still
         * show as read and never be marked read again (#372 QA). The first call is the open [load] in `init`
         * already covers; each later one reads the message again, as on a first open.
         */
        fun onShown(keepShown: Boolean = false) {
            // Shown (again): the view model is kept per message, so a message left and come back to, after an
            // Undo, can be archived or deleted again (#1040 review).
            leaving = false
            if (!shown) {
                shown = true
                return
            }
            markedRead = false
            // A conversation's card keeps its body on screen while it reads again, so the list never jumps (#1383);
            // a failed one keeps its error row until its body is there, not the screen-tall loading state (#2311
            // review).
            if (keepShown && (_state.value is MessageState.Ready || _state.value is MessageState.Failed)) {
                loadFrom(savedFailure(), keepShown = true)
            } else {
                reload()
            }
        }

        /**
         * A conversation card is on screen enough to count as seen (#2220, #1383): "Mark as read: On open" marks it now,
         * if its load has finished, or as soon as it does. Once only; a later read again marks as [onShown] says. A
         * failed card shows only its error and Try again, so it isn't seen: its retried body is neither marked read
         * nor shown with a trusted sender's images until it's on screen enough again (#2311).
         */
        fun onShownEnough() {
            if (_state.value is MessageState.Failed) return
            // Still loading: seen once the body shows, not if the load fails (#2311 review).
            if (_state.value !is MessageState.Ready) {
                seenWhileLoading = true
                return
            }
            releaseRemote()
            if (seenEnough) return
            seenEnough = true
            viewModelScope.launch {
                if (settings.markReadMode.first() != MarkReadMode.ON_OPEN) return@launch
                // What shows now, not when this was called: a read again may have followed a move since (#2220
                // self-review).
                (_state.value as? MessageState.Ready)?.let { markShownRead(it) }
            }
        }

        /**
         * Shows [failed] (#2311 review): a conversation card then shows only its error and Try again, so it isn't seen,
         * whatever was seen before it failed. Its body, once loaded again, stays unread with a trusted sender's images
         * held until it's on screen enough again, even if only its header peeks in when it's read again.
         */
        private fun showFailed(failed: MessageState.Failed) {
            _state.value = failed
            // The message went: the sheet doesn't come back by itself with a retry (#3025).
            closeBlockSheet()
            seenWhileLoading = false
            if (!markWhenShown) return
            seenEnough = false
            imagesSeen = false
        }

        /**
         * A body is about to be published: an [onShownEnough] that came while it loaded counts now (#2311 review), so
         * it's published with its images and marked read as a body seen would be.
         */
        private fun seenOnceLoaded() {
            if (!seenWhileLoading) return
            seenWhileLoading = false
            imagesSeen = true
            seenEnough = true
        }

        /**
         * Seen on this visit: a trusted sender's remote images held back until then load (#2225). The page loaded
         * with them refused, so an HTML body loads again; a plain-text one, or a message whose images load anyway
         * ("Show images"), needs nothing.
         */
        private fun releaseRemote() {
            if (imagesSeen) return
            imagesSeen = true
            val ready = _state.value as? MessageState.Ready ?: return
            if (!ready.remoteHeld) return
            val released = ready.copy(remoteHeld = false)
            val reload = !ready.remoteShown && released.remoteShown && ready.message.body is MessageBody.Html
            _state.value = if (reload) released.copy(pageLoad = ready.pageLoad + 1) else released
        }

        /**
         * A conversation card left (#2225 self-review): when it comes back, its new page holds a trusted sender's
         * remote images again until it's on screen enough, so a peek on its return fetches nothing either.
         */
        private fun holdRemote() {
            if (!markWhenShown) return
            imagesSeen = false
            seenWhileLoading = false
            _state.update { (it as? MessageState.Ready)?.copy(remoteHeld = true) ?: it }
        }

        /** Asks for the snooze to be read again; conflated, so an older read never wins over a newer one. */
        private val snoozeRefresh = Channel<Unit>(Channel.CONFLATED)

        /** This message's unsubscribe email was sent (#1057): its action isn't offered again. */
        private var unsubscribeEmailSent = false

        /** This message's unsubscribe email couldn't be sent (#3162): its web page is offered instead, if it has one. */
        private var unsubscribeEmailFailed = false

        /**
         * One-click requests in a row that ended with no connection or no answer (#3181 review), for
         * [oneClickUnreachedId]: a follow to the message's copy starts again.
         */
        private var oneClickUnreached = 0
        private var oneClickUnreachedId = 0L

        /**
         * One-click was dropped for the message's other ways (#3161): kept across a reload, so the next tap still
         * uses them and the notice that pointed there stays true. Not set when there is nothing else to use, or for
         * a failure on this side ([OneClickOutcome.Failed]): a reload offers one-click again then.
         */
        private var oneClickDropped = false

        private val _confirmForGood = MutableStateFlow<Long?>(null)

        /**
         * The message a Delete would delete for good, waiting for the user's yes (#1068); null when nothing is
         * asked. Per message (this view model's), so the question can't carry over to another one.
         */
        val confirmForGood: StateFlow<Long?> = _confirmForGood.asStateFlow()

        /**
         * The message [confirmForGood] asked about and its account, read before the core was asked. It stands in
         * only when no message is shown at the user's yes (a reload may have left none): the shown message's own
         * account wins (#1790 self-review).
         */
        private var askedAbout: Pair<Long, Long>? = null

        /** An Archive or Delete is on its way: more are ignored until the screen leaves or it's refused. */
        private var leaving = false

        private val _blockCandidates = MutableStateFlow<List<BlockCandidate>>(emptyList())

        /** Whom "Block sender" offers for the message shown (#3025); empty hides it. */
        val blockCandidates: StateFlow<List<BlockCandidate>> = _blockCandidates.asStateFlow()

        /** The message [blockCandidates] were read for. */
        private var candidatesFor: Long? = null

        /**
         * Whether the block sheet is open (#3025). Kept here, not by the screen: a rotation can move the message to
         * the other pane, where the screen's own saved state isn't found, and the message is read again after it.
         */
        val blockSheetOpen: StateFlow<Boolean> = saved.getStateFlow(blockSheetKey, false)

        fun openBlockSheet() {
            saved[blockSheetKey] = true
        }

        fun closeBlockSheet() {
            saved[blockSheetKey] = false
        }

        // Colour flags are sent one at a time, in the order they were ticked (#944 review): quick on-off
        // ticks run on IO threads and could otherwise reach the core in either order.
        private val colourOrder = Mutex()

        /**
         * A message's inline images by Content-ID, the open of it they were read for (#1377), and which core read
         * this was. [parts] is null when the body isn't downloaded or the core failed.
         */
        private class InlineParts(
            val messageId: Long,
            val open: Long,
            val parts: Map<String, InlinePart?>?,
            val read: Long,
        )

        /** Held while the core reads the inline images, so parallel requests read them once. */
        private val inlineLoad = Any()

        private val inlineParts = AtomicReference<InlineParts?>(null)

        /** Counts reloads and closes: images read before one are never kept after it. */
        private val inlineOpen = AtomicLong()

        /** The message left the screen: no image is read or kept until it's loaded again (#1377 review). */
        @Volatile private var inlineClosed = false

        /**
         * An image was refused because the message was closed: its page loads again once the message is read. Taken
         * when a read publishes, so a refusal while it runs counts, and a read cancelled or failed leaves it.
         */
        private val refusedWhileClosed = AtomicBoolean(false)

        /** Counts the core's reads of the inline images. */
        private val inlineReads = AtomicLong()

        /** The last read that found nothing, which the requests that waited for it share (#1377 review). */
        @Volatile private var inlineMissed: InlineParts? = null

        /**
         * A Share or a Print the core is still reading for, or whose sheet or print dialog is up or opening (#1407
         * review and QA): a second tap does nothing until it ends. Either one held makes a tap on the other do nothing
         * too: Print sits under Share in More, and a quick second tap lands on it while the menu fades (#1407 QA, PR
         * #1789). Taps come on the main thread, so the check on one guard and the take of the other can't interleave.
         */
        private val sharing = SheetGuard()
        private val printing = SheetGuard()

        /** A save in flight: a second tap does nothing while it runs (#555 self-review). */
        private var trusting: Job? = null

        init {
            // Shows where a follow found it before, at once (#1120), and checks again.
            reload()
            viewModelScope.launch {
                // A provider server name was saved or cleared: read the sender check again at once.
                senderTrust.version.drop(1).collect { refresh() }
            }
            viewModelScope.launch {
                // A wake moving the message lands with a change: "Waking…" and the disabled Snooze
                // follow the snooze row, with no timer (#431). Only while the message shows a snooze.
                core.events
                    .filter { it is CoreEvent.MessagesChanged }
                    .filter { (_state.value as? MessageState.Ready)?.snooze != null }
                    .collect { snoozeRefresh.trySend(Unit) }
            }
            viewModelScope.launch {
                for (ask in snoozeRefresh) refreshSnooze()
            }
        }

        /** Reads the message's snooze again and applies it to the state as it is now. */
        private suspend fun refreshSnooze() {
            val info =
                try {
                    core.snoozeInfo(messageId)
                } catch (_: SnoozeFailure.NotFound) {
                    // The wake landed and took this row with it: the message is back in its folder.
                    effects.post(MessageEffect.Close)
                    return
                } catch (_: SnoozeFailure) {
                    return
                }
            _state.update { (it as? MessageState.Ready)?.copy(snooze = info) ?: it }
        }

        /** Reads the shown message again without the loading state, for example after [SenderTrustChanges]. */
        private fun refresh() {
            // Left (its decrypted copy closed): not read again with nothing showing it, which would decrypt it again
            // (#1514). [onShown] reads it afresh when it comes back (#555 review).
            if (inlineClosed) return
            val ready = _state.value as? MessageState.Ready ?: return
            loading?.cancel()
            loading =
                viewModelScope.launch {
                    try {
                        // The tap's own flag, not the shown state's: a refresh that cancels a Show images load
                        // still loads them, and keeps the button from going dead (#555 self-review).
                        val message = core.getMessage(messageId, remoteAllowed)
                        // From what shows now, not when the refresh began: the card may have been seen meanwhile, its
                        // page loaded again with its images (#2225 self-review).
                        val now = _state.value as? MessageState.Ready ?: ready
                        _state.value =
                            now.copy(
                                message = message,
                                remoteAllowed = remoteAllowed,
                                unsubscribe = unsubscribeOffer(),
                                snooze = snoozeOf(),
                                remoteHeld = !imagesSeen,
                            )
                    } catch (e: SyncFailure.Failed) {
                        showFailed(MessageState.Failed(e.kind))
                    }
                }
        }

        /** Reads the shown message again, without the loading state: its calendar invite's answer changed (#263). */
        fun reread() = refresh()

        /** Retry after a failure: loads the message, with the loading state as Retry's feedback (#1133 review). */
        fun load() = loadFrom(savedFailure = null)

        /**
         * The screen came back (a rotation, a theme or font change, a re-created view model): where a follow found
         * the message is shown at once, never a spinner over its Go to button, while this checks again (#1120).
         */
        private fun reload() = loadFrom(savedFailure())

        /**
         * The body's Unlock worked: read again with a shown page kept, as a card back on screen does, so a
         * conversation card doesn't shrink to a spinner under the finger and the list doesn't jump (#2007; #2777
         * review).
         */
        private fun reloadKept() = loadFrom(savedFailure(), keepShown = _state.value is MessageState.Ready)

        /** Loads the message, downloading the body first if needed, showing [savedFailure] or the loading state. */
        private fun loadFrom(
            savedFailure: MessageState.Failed?,
            keepShown: Boolean = false,
        ) {
            loading?.cancel()
            dropInlineParts()
            inlineClosed = false
            if (!keepShown) _state.value = savedFailure ?: MessageState.Loading
            // A kept page is this message's own: one that a follow switched to its copy shows the failure (#2137 review).
            val startId = messageId
            loading =
                viewModelScope.launch {
                    try {
                        var message = core.getMessage(messageId, remoteAllowed)
                        // The message's own account, kept with where it went (#1856): the screen's may be another.
                        val account = message.accountId.takeIf { it > 0 }
                        if (message.body is MessageBody.NotDownloaded) {
                            // Moved on the server since it was indexed: the core opens the copy where it went,
                            // and this shows it (#748).
                            val followed = core.fetchBodyFollowing(messageId)
                            // Folders where the core found a row gone: their sync, in the background, confirms that and
                            // drops the stale rows from lists and search (#1026). The core decides which; the open path
                            // never deletes a row.
                            followed.staleFolders.forEach(folderRefresher::refreshSoon)
                            // A page kept through a failure is this message's own: one that moved shows the failure,
                            // as its actions and close now go to the copy (#2007 self-review).
                            val stillShown = followed.messageId == messageId
                            // The copy, even when its body failed: Retry loads it, not the gone original (#986).
                            messageId = followed.messageId
                            // An open block sheet waits for the copy's own senders: a block names the message shown.
                            if (!stillShown) _blockCandidates.value = emptyList()
                            saved[copyKey] = followed.messageId
                            // The follow's answer is the news, whatever was kept: where it went (#979), kept for the
                            // screen's return (#1120), or nothing found, or another failure, which forget it.
                            val movedTo = followed.movedTo
                            val kind = followed.failure
                            if (kind != null && movedTo != null) {
                                keepWhereItWent(kind, movedTo, account)
                            } else {
                                forgetWhereItWent()
                            }
                            if (kind != null) {
                                if (!stillShown || !keepPage(kind, keepShown)) {
                                    showFailed(MessageState.Failed(kind, movedTo, account.takeIf { movedTo != null }))
                                }
                                return@launch
                            }
                            message = core.getMessage(messageId, remoteAllowed)
                        }
                        // It opened (the copy, or the message itself after all): nothing to keep.
                        forgetWhereItWent()
                        // The card left while this read (a conversation card reads once its header peeks in, #2220
                        // self-review): its close came first, so the copy this read opened is closed now (#1514).
                        if (inlineClosed) {
                            val id = messageId
                            withContext(Dispatchers.IO) { core.closeMessage(id) }
                        }
                        seenOnceLoaded()
                        if (bodyUnlocked.getAndSet(false) &&
                            stillLocked(message)
                        ) {
                            effects.post(MessageEffect.StillLocked)
                        }
                        _state.value =
                            MessageState.Ready(
                                message,
                                remoteAllowed,
                                unsubscribe = unsubscribeOffer(),
                                snooze = snoozeOf(),
                                pageLoad = pageLoadAfterRead(),
                                remoteHeld = !imagesSeen,
                            )
                        if (seenEnough && settings.markReadMode.first() == MarkReadMode.ON_OPEN) {
                            (_state.value as? MessageState.Ready)?.let { markShownRead(it) }
                        }
                    } catch (e: SyncFailure.Failed) {
                        // The gone original's row was dropped (#1026), so the core can say nothing new: where a
                        // follow found it still stands (#1120), as kept now (read afresh, not at the start).
                        // Any other failure replaces it, as on the follow's own path.
                        val kept = if (e.kind == SyncErrorKind.MESSAGE_GONE) savedFailure() else null
                        if (kept == null) forgetWhereItWent()
                        if (kept != null || messageId != startId || !keepPage(e.kind, keepShown)) {
                            showFailed(kept ?: MessageState.Failed(e.kind))
                        }
                    }
                }
        }

        /**
         * Whether a read again with the page kept shown ([keepShown], a conversation card back on screen) keeps that
         * page after failing with [kind] (#2007): only a passing failure ([PASSING_KINDS]) does, so the card doesn't
         * shrink to an error row under the finger and the list doesn't jump. Any other failure (gone, moved, a
         * sign-in, a reset folder) shows, with its action (#2137 review). A kept page reloads the images refused
         * while it was closed: no read publishes it to do that (#2137 review).
         */
        private suspend fun keepPage(
            kind: SyncErrorKind,
            keepShown: Boolean,
        ): Boolean {
            val shown = _state.value as? MessageState.Ready
            if (!keepShown || kind !in PASSING_KINDS || shown == null) return false
            val pageLoad = pageLoadAfterRead()
            if (pageLoad != shown.pageLoad) _state.value = shown.copy(pageLoad = pageLoad)
            // Shown again, so read again, as a read that worked does: the kept page's seen flag may be from before
            // the list marked it unread (#2137 self-review).
            if (seenEnough && settings.markReadMode.first() == MarkReadMode.ON_OPEN) {
                val now = _state.value as? MessageState.Ready
                if (now != null) markShownRead(now.copy(message = now.message.copy(isSeen = false)))
            }
            return true
        }

        /**
         * Share (#1407): the core's subject and plain text, for the share sheet. Nothing when the body isn't there
         * (any more) or the core fails: the menu offers it only for a downloaded body.
         */
        fun share() {
            val id = messageId
            // One at a time: a second tap while the core reads doesn't open a second sheet, nor while Print is up.
            if (printing.held() || !sharing.take()) return
            val generation = openGeneration.get()
            viewModelScope.launch {
                var shown = false
                try {
                    val shared =
                        try {
                            core.shareText(id)
                        } catch (_: SyncFailure) {
                            null
                        } ?: return@launch
                    // Left for good while the core read (#1407 review): the sheet doesn't open by itself on a later
                    // visit.
                    if (generation != openGeneration.get()) return@launch
                    // Held while the sheet opens and is up (#1407 QA): a second quick tap opens no second sheet.
                    // The screen frees it when it's back from the sheet, or when the sheet couldn't open.
                    shown = sharing.shown()
                    effects.post(MessageEffect.Share(shared.subject, shared.text))
                } finally {
                    // Nothing to show: free. Left for good, onHidden freed it already, and a tap on the next visit
                    // may hold it now.
                    if (!shown && generation == openGeneration.get()) sharing.free()
                }
            }
        }

        /**
         * Print (#1407): the core's print document, headed with [labels], with remote images only if the reader shows
         * them now. Nothing when the body isn't there (any more) or the core fails.
         */
        fun print(labels: PrintLabels) {
            val ready = _state.value as? MessageState.Ready ?: return
            val id = messageId
            // The user's latest choice, which `_state` shows only once the core has answered "Show images" (#1833).
            val remoteChosen = remoteAllowed || ready.remoteAllowed
            // Not over the share sheet either: a quick second tap on Share lands here as the menu fades (#1407 QA).
            if (sharing.held() || !printing.take()) return
            val generation = openGeneration.get()
            viewModelScope.launch {
                var shown = false
                try {
                    val print =
                        try {
                            val document = core.printDocument(id, remoteChosen, labels) ?: return@launch
                            // Left for good, or closed, while the core built it: no read after the close, which for an
                            // OpenPGP message would decrypt it again and keep it open with no view showing it (#1514).
                            if (generation != openGeneration.get() || inlineClosed) return@launch
                            val parts =
                                try {
                                    withContext(Dispatchers.IO) { core.inlineParts(id) }
                                } catch (_: SyncFailure) {
                                    null
                                }
                            // The core loads a trusted sender's images itself (`print_document`), so the web view must
                            // too.
                            val remote = remoteChosen || ready.message.imagesAllowed
                            MessageEffect.Print(document, ready.message.subject, remote, id, parts, generation)
                        } catch (_: SyncFailure) {
                            return@launch
                        }
                    // Left for good while the core read (#1407 review): no print dialog by itself on a later visit.
                    if (generation != openGeneration.get()) return@launch
                    // Held while the print loads and its dialog is up (#1407 QA): a second quick tap prints once. The
                    // screen frees it when it's back from the dialog, or when the print couldn't start. While the
                    // page loads, a pause and resume don't free it (#1833): `printDialogOpened` ends that stage.
                    shown = printing.loading()
                    effects.post(print)
                } finally {
                    // Nothing to print: free. Left for good, onHidden freed it already, and a tap on the next visit
                    // may hold it now.
                    if (!shown && generation == openGeneration.get()) printing.free()
                }
            }
        }

        /** The share sheet couldn't open (#1407 QA): Share takes a tap again. */
        fun shareNotOpened() = sharing.free()

        /**
         * [print]'s dialog couldn't be asked for, or the print was dropped (#1407 QA): Print takes a tap again. Only for
         * this visit's print: a late one from a visit that was left (which freed it then) leaves a newer tap's hold, so
         * neither a second print nor the share sheet opens over it (PR #1789 self-review).
         */
        fun printNotStarted(print: MessageEffect.Print) {
            if (print.generation == openGeneration.get()) printing.free()
        }

        /**
         * [print]'s dialog was asked for (#1833): the guard now follows the screen's pauses, so Print takes a tap again
         * once the dialog has come and gone. Only for this visit's print, as with [printNotStarted].
         */
        fun printDialogOpened(print: MessageEffect.Print) {
            if (print.generation == openGeneration.get()) printing.dialogOpened()
        }

        /**
         * Whether [print]'s dialog may still open (#1407 review): not once the reader was left for good while its page
         * loaded, as no dialog opens by itself over another screen. A rotation keeps it.
         */
        fun printStillWanted(print: MessageEffect.Print): Boolean = openGeneration.get() == print.generation

        /** The screen went behind something, such as the share sheet or print dialog it opened (#1407 QA). */
        fun onScreenPaused() {
            sharing.paused()
            printing.paused()
        }

        /** The screen is no longer started (Home): a sheet asked for now opens only once it is back (#1833). */
        fun onScreenStopped() {
            sharing.stopped()
            printing.stopped()
        }

        /** The screen is started again, before its resume (#1833). */
        fun onScreenStarted() {
            sharing.started()
            printing.started()
        }

        /**
         * The screen is in front again (#1407 QA): a sheet or dialog it went behind has closed, so Share and Print take
         * a tap again. A read still running, or a sheet not yet up, keeps its guard.
         */
        fun onScreenResumed() {
            sharing.resumed()
            printing.resumed()
        }

        /**
         * A `cid:` image for [print]'s web view (#1407 review): from the parts read when Print was tapped, so it still
         * answers once the message is closed. One left out for its size, or every one when that read failed, is read
         * alone, but only while the message is open in the visit Print came from (a rotation keeps it): after the
         * close, reading would decrypt an OpenPGP message again and keep it open with no view showing it (#1514).
         * Called on the web view's thread.
         */
        fun printInlinePart(
            print: MessageEffect.Print,
            contentId: String,
        ): InlinePart? {
            val parts = print.inlineParts
            if (parts != null) {
                if (contentId !in parts) return null
                parts[contentId]?.let { return it }
            }
            if (inlineClosed || messageId != print.messageId || openGeneration.get() != print.generation) return null
            return try {
                core.inlinePart(print.messageId, contentId)
            } catch (_: SyncFailure) {
                null
            }
        }

        /** The user tapped "Show images". Applies to this message only. */
        fun loadRemoteImages() {
            if (remoteAllowed) return
            remoteAllowed = true
            if (_state.value !is MessageState.Ready) return
            loading?.cancel()
            loading =
                viewModelScope.launch {
                    try {
                        val unsubscribe = (_state.value as? MessageState.Ready)?.unsubscribe
                        _state.value =
                            MessageState.Ready(
                                core.getMessage(messageId, true),
                                true,
                                unsubscribe = unsubscribe,
                                snooze = snoozeOf(),
                                remoteHeld = !imagesSeen,
                            )
                    } catch (e: SyncFailure.Failed) {
                        showFailed(MessageState.Failed(e.kind))
                    }
                }
        }

        /**
         * The user chose "Always for <address>" or "Always for <domain>" in the banner (#555): the core saves the
         * sender [kind] the message's [MessageDetail.imageTrustOffer] names, for the message's account, and every
         * open message reads itself again through [SenderTrustChanges], this one with its images. Nothing without an
         * offer: the core only offers a sender whose mail passed authentication.
         */
        fun trustImages(kind: TrustKind) {
            val message = (_state.value as? MessageState.Ready)?.message ?: return
            val offer = message.imageTrustOffer ?: return
            if (message.accountId <= 0) {
                // No account to save it for: said, not a menu entry that does nothing (#555 review).
                effects.post(MessageEffect.TrustFailed)
                return
            }
            val value =
                when (kind) {
                    TrustKind.ADDRESS -> offer.address
                    TrustKind.DOMAIN -> offer.domain
                }
            if (trusting?.isActive == true) return
            trusting =
                viewModelScope.launch {
                    try {
                        // The save and the refresh are one step, as for the server name (#492 review): leaving the
                        // message mid-save still tells the other open messages.
                        withContext(NonCancellable) {
                            core.trustImageSender(message.accountId, kind, value)
                            senderTrust.changed()
                        }
                    } catch (_: TrustedImagesFailure) {
                        effects.post(MessageEffect.TrustFailed)
                    }
                }
        }

        /**
         * Moves the message to the account's Archive folder, then [MessageEffect.Left]. Held like a swipe, so the
         * list shows "Archived · Undo" for it (#1008), as a message of its own account; [accountId], the screen's,
         * stands in only until the message is read (#1068).
         */
        fun archive(accountId: Long) = actWithUndo(MessageAction.Archive, SwipeAction.ARCHIVE, accountId)

        /**
         * Moves the message to Trash with Undo, as [archive] does (#1008), then [MessageEffect.Left]. One the core
         * says a Delete deletes for good (it is in Trash already) deletes nothing yet: [confirmForGood] asks first,
         * and [deleteForGood] deletes it once confirmed (#1068).
         */
        fun delete(accountId: Long) = actWithUndo(MessageAction.Delete, SwipeAction.DELETE, accountId)

        /**
         * Deletes message [id] for good, once the user confirmed it (#1068); then [MessageEffect.Left]. Nothing if
         * another message is shown by now (#1088 self-review). Asked of the core again first: one that is no
         * longer a for-good delete (a sync moved it out of Trash) takes the undoable path instead.
         */
        fun deleteForGood(
            id: Long,
            accountId: Long,
        ) {
            _confirmForGood.value = null
            val asked = askedAbout
            askedAbout = null
            if (id != messageId || leaving) return
            leaving = true
            // Its account: the shown message's if there is one, else as read when the question was asked, as a
            // reload while the dialog shows or while the core is asked again may leave none shown (#1790 review).
            val account = accountOf(asked?.takeIf { it.first == id }?.second ?: accountId)
            viewModelScope.launch {
                val folder = (_state.value as? MessageState.Ready)?.message?.folderId ?: 0L
                val stillForGood =
                    try {
                        core.countDeletedForGood(oneMessage(id, folder)) > 0
                    } catch (e: ActionFailure) {
                        leaving = false
                        refused(e)
                        return@launch
                    }
                leaving = false
                // The message checked, by its id: a body fetch may have followed it to a new id meanwhile, and the
                // new one wasn't checked (#1088 review).
                if (id != messageId) return@launch
                if (stillForGood) {
                    act(MessageAction.Delete, close = { MessageEffect.Left(it) })
                } else {
                    actWithUndo(MessageAction.Delete, SwipeAction.DELETE, account)
                }
            }
        }

        /** The "Delete for good?" question was dismissed: the message stays (#1068). */
        fun cancelDeleteForGood() {
            _confirmForGood.value = null
            askedAbout = null
        }

        /**
         * [action] through the core's held path (as a swipe, #640), then its Undo handed to the list and
         * [MessageEffect.Left] (#1008). The offer's time starts before the call, where the core's hold starts, and
         * one already spent isn't handed over. A refusal is said as [act] says it, with no offer.
         */
        private fun actWithUndo(
            action: MessageAction,
            swipe: SwipeAction,
            accountId: Long,
        ) {
            // One at a time: a repeated key or a double tap would act on a message already leaving (#1040 review).
            if (leaving) return
            leaving = true
            // The message this acts on, read once: a body fetch may follow it to a new id meanwhile (#748).
            val id = messageId
            // Its account, read now: once the call returns, a reload may have left the state Loading (#1068 review).
            val account = accountOf(accountId)
            viewModelScope.launch {
                try {
                    // Asked of the core every time: it reads each message's own folder, so this doesn't need the
                    // screen's state (#1040 review).
                    val folder = (_state.value as? MessageState.Ready)?.message?.folderId ?: 0L
                    val forGood =
                        action == MessageAction.Delete && core.countDeletedForGood(oneMessage(id, folder)) > 0
                    val offeredAt = clock.now()
                    if (forGood) {
                        // Nothing to undo, so ask first (#1068): nothing is deleted until the user confirms. State,
                        // not a one-off effect, so it can't wait unread and pop up at a later open (#1088 review).
                        leaving = false
                        askedAbout = id to account
                        _confirmForGood.value = id
                        return@launch
                    }
                    core.swipeAction(id, action, undoable = true)
                    val offer = UndoOffer(id, swipe, offeredAt)
                    val left = undoTimeLeft(offeredAt, clock.now(), UNDO_WINDOW_MS)
                    if (left > 0) handOff.handToList(offer, account)
                    effects.post(MessageEffect.Left(id))
                } catch (e: ActionFailure) {
                    leaving = false
                    refused(e)
                }
            }
        }

        /**
         * Reads [blockCandidates] for [message] (#3025). The full reader's screen asks: a conversation's card offers
         * no block, so it doesn't read them. Read again for the same message (a rotation), they stay meanwhile, so an
         * open sheet doesn't close.
         */
        suspend fun readBlockCandidates(message: MessageDetail) {
            if (candidatesFor != message.id) _blockCandidates.value = emptyList()
            candidatesFor = message.id
            _blockCandidates.value =
                try {
                    core.blockCandidates(oneMessage(message.id, message.folderId))
                } catch (_: BlockFailure) {
                    emptyList()
                }
            // Nobody to offer hides the sheet: closed, so a later read doesn't open it again by itself.
            if (_blockCandidates.value.isEmpty()) closeBlockSheet()
        }

        /**
         * Blocks [choices] and moves the message to Trash, then hands one Undo for both to the list and leaves, as
         * [actWithUndo] does (#3025). A refusal is said and nothing changed.
         */
        fun block(choices: List<BlockChoice>) {
            closeBlockSheet()
            if (leaving || choices.isEmpty()) return
            leaving = true
            val id = messageId
            val account = choices.first().accountId
            val candidates = _blockCandidates.value
            viewModelScope.launch {
                try {
                    val offeredAt = clock.now()
                    val applied = core.blockSenders(choices)
                    val offer =
                        UndoOffer(id, SwipeAction.DELETE, offeredAt, blockedUndo(applied, choices, candidates))
                    if (undoTimeLeft(offeredAt, clock.now(), UNDO_WINDOW_MS) > 0) handOff.handToList(offer, account)
                    if (applied.skippedWaking > 0u) {
                        handOff.notice(R.string.bulk_skipped_waking, account, clock.now())
                    }
                    effects.post(MessageEffect.Left(id))
                } catch (e: BlockFailure) {
                    leaving = false
                    effects.post(MessageEffect.BlockRefused(blockRefusalText(e)))
                }
            }
        }

        /**
         * The account of the message shown: its own, from the core, as the conversation hands over (#839). A
         * message of another account, opened from a search of every account, isn't the screen's (#1068). [screen]
         * stands in until the message is read.
         */
        private fun accountOf(screen: Long): Long =
            (_state.value as? MessageState.Ready)?.message?.accountId?.takeIf { it > 0 } ?: screen

        private fun oneMessage(
            id: Long,
            folder: Long,
        ) = BulkSelection(messageIds = listOf(id), folderId = folder, threadIds = emptyList())

        /** Moves the message to folder [folderId]; then [MessageEffect.Left]. */
        fun moveTo(folderId: Long) = act(MessageAction.Move(folderId), close = { MessageEffect.Left(it) })

        /** Marks the message unread and closes it, so it isn't marked read again at once. */
        fun markUnread() = act(MessageAction.MarkUnread, close = { MessageEffect.Close })

        /**
         * For [MarkReadMode.AFTER_DELAY]: marks the shown message read after [MARK_READ_DELAY_MS]. The screen
         * calls it while the message is on screen, so leaving sooner cancels it and the message stays unread.
         */
        suspend fun markReadAfterDelay() {
            delay(MARK_READ_DELAY_MS)
            (_state.value as? MessageState.Ready)?.let { markShownRead(it) }
        }

        /** "Mark as read" in the toolbar, for an unread message (any mode, and the only way with MANUAL). */
        fun markReadByHand() {
            val ready = _state.value as? MessageState.Ready ?: return
            viewModelScope.launch { markShownRead(ready) }
        }

        private suspend fun markShownRead(ready: MessageState.Ready) {
            if (ready.message.isSeen) return
            // Only when this call marked it: a second tap (or the timer) while the first is still running, or a
            // call that failed, leaves the toolbar as it was (#372 review).
            if (markRead(ready.message)) {
                // Marked: the toolbar offers "Mark as unread" again.
                (_state.value as? MessageState.Ready)?.let {
                    _state.value = it.copy(message = it.message.copy(isSeen = true))
                }
            }
        }

        /**
         * Unsubscribes the way [unsubscribeMethod] says, with [canEmail] (#3162): the message's account can send. Call
         * only after the user confirmed: one-click sends the request now; the email and web methods hand over to
         * compose or the browser.
         */
        fun unsubscribe(canEmail: Boolean = true) {
            val ready = _state.value as? MessageState.Ready ?: return
            val info = ready.unsubscribe ?: return
            if (ready.unsubscribing) return
            when (unsubscribeMethod(info, canEmail)) {
                UnsubscribeMethod.ONE_CLICK -> {
                    _state.value = ready.copy(unsubscribing = true)
                    val requestedId = messageId
                    viewModelScope.launch {
                        val outcome =
                            try {
                                when (core.oneClickUnsubscribe(messageId)) {
                                    OneClickResult.CONFIRMED -> OneClickOutcome.Confirmed
                                    OneClickResult.REDIRECTED -> OneClickOutcome.Redirected
                                }
                            } catch (failure: UnsubscribeFailure) {
                                oneClickOutcomeOf(failure)
                            }
                        if (oneClickUnreachedId != requestedId) oneClickUnreached = 0
                        oneClickUnreachedId = requestedId
                        oneClickUnreached = if (outcome.retries) oneClickUnreached + 1 else 0
                        // Decided on the options shown now, which a reload while the request ran may have replaced,
                        // and kept whether or not the screen is loading (#3181 self-review). Confirmed: no button any
                        // more. No connection or no answer: one-click is tried again on the next tap, up to
                        // ONE_CLICK_TRIES in a row when there is another way (#3181 review). Anything else, a redirect
                        // included: the other methods (#3161).
                        val shown = (_state.value as? MessageState.Ready)
                        val other = hasOtherWay(shown?.unsubscribe ?: info)
                        val drop =
                            outcome != OneClickOutcome.Confirmed &&
                                !(outcome.retries && (oneClickUnreached < ONE_CLICK_TRIES || !other))
                        if (drop && other && outcome != OneClickOutcome.Failed) oneClickDropped = true
                        shown?.let {
                            val left =
                                when {
                                    outcome == OneClickOutcome.Confirmed -> null
                                    drop -> it.unsubscribe?.copy(oneClick = false)
                                    else -> it.unsubscribe
                                }
                            _state.value = it.copy(unsubscribing = false, unsubscribe = left)
                        }
                        // The next tap uses the other way: on the screen now, or on the reloaded one.
                        val otherWay = drop && other && (shown != null || oneClickDropped)
                        effects.post(MessageEffect.Unsubscribed(outcome, otherWay))
                    }
                }
                UnsubscribeMethod.EMAIL -> {
                    val m = info.mailto ?: return
                    viewModelScope.launch {
                        effects.post(
                            MessageEffect.ComposeUnsubscribe(
                                ComposePrefill(
                                    to = m.address,
                                    subject = unsubscribeSubject(m.subject),
                                    body = m.body ?: "",
                                    // From the message's own account (#1785), fixed now: the effect may be acted on
                                    // after a reload, when the screen no longer shows this message.
                                    accountId = ready.message.accountId.takeIf { it > 0 },
                                ),
                            ),
                        )
                    }
                }
                UnsubscribeMethod.WEB -> {
                    // Not through checkTappedLink, as a tapped link is: the confirmation the user just accepted
                    // named this page by the core's check_link, with its warnings (#2582).
                    val url = info.webUrl ?: return
                    viewModelScope.launch { effects.post(MessageEffect.OpenUnsubscribePage(url)) }
                }
                null -> {}
            }
        }

        /** The unsubscribe email was sent from the confirm (#1057): the action goes, so it isn't sent twice. */
        fun emailUnsubscribeSent() {
            unsubscribeEmailSent = true
            (_state.value as? MessageState.Ready)?.let { _state.value = it.copy(unsubscribe = null) }
        }

        /**
         * The unsubscribe email couldn't be sent (#3162): when the message has a web page, its email isn't offered
         * again, so the next tap opens the page.
         */
        fun emailUnsubscribeFailed() {
            unsubscribeEmailFailed = true
            (_state.value as? MessageState.Ready)?.let { ready ->
                ready.unsubscribe?.let { _state.value = ready.copy(unsubscribe = withoutFailedEmail(it)) }
            }
        }

        /** [info] without its email once that failed, when it has a web page to use instead (#3162). */
        private fun withoutFailedEmail(info: UnsubscribeInfo): UnsubscribeInfo =
            if (unsubscribeEmailFailed && info.webUrl != null) info.copy(mailto = null) else info

        /** [info] as this screen left it: without one-click once that was dropped (#3161), and [withoutFailedEmail]. */
        private fun asLeft(info: UnsubscribeInfo): UnsubscribeInfo =
            withoutFailedEmail(if (oneClickDropped) info.copy(oneClick = false) else info)

        /** [info] offers an email or a web page besides one-click. */
        private fun hasOtherWay(info: UnsubscribeInfo): Boolean = info.mailto != null || info.webUrl != null

        /**
         * The unsubscribe options to show: none once its email was sent, even after a refresh (#1089 review); its web
         * page in place of an email that failed, and no one-click once that was dropped, also after a refresh
         * (#3162, #3161).
         */
        private suspend fun unsubscribeOffer() =
            if (unsubscribeEmailSent) null else core.unsubscribeOptions(messageId)?.let(::asLeft)

        /** Snoozes the message until [wakeAt] (Unix seconds) and closes it: it leaves this folder. */
        fun snooze(wakeAt: Long) =
            snoozeAction {
                core.snooze(messageId, wakeAt)
            }

        /** Brings a snoozed message back now (not marked unread) and closes it. */
        fun unsnooze() = snoozeAction { core.unsnooze(messageId) }

        private fun snoozeAction(block: suspend () -> Unit) {
            viewModelScope.launch {
                try {
                    block()
                    effects.post(MessageEffect.Close)
                    // The background wake follows the new next wake time, so the message comes back at its time
                    // with the app closed (#1426). After the close, so the screen never waits on it, and finished
                    // even if the closing screen ends this scope.
                    withContext(NonCancellable) { snoozeWakes.reschedule() }
                } catch (e: SnoozeFailure) {
                    val reason =
                        when (e) {
                            is SnoozeFailure.NoMessageId -> ActionRefusal.CANNOT_SNOOZE
                            is SnoozeFailure.Waking -> ActionRefusal.WAKING
                            else -> ActionRefusal.FAILED
                        }
                    // Waking: the message now shows as waking, with snoozing disabled until it lands.
                    if (e is SnoozeFailure.Waking) snoozeRefresh.trySend(Unit)
                    effects.post(MessageEffect.ActionRefused(reason))
                }
            }
        }

        private suspend fun snoozeOf(): SnoozeInfo? =
            try {
                core.snoozeInfo(messageId)
            } catch (_: SnoozeFailure) {
                null
            }

        /**
         * Writes an attachment into [dir] (created if needed) and returns the file, or why it couldn't be written
         * (M2-04, #2764). A decrypted message's attachment goes to this screen's own folder under
         * [protectedAttachmentRoot] instead, deleted by [closeDecryptedAttachments] (#526).
         */
        suspend fun attachmentFile(
            partId: String,
            dir: java.io.File,
        ): AttachmentResult =
            try {
                val file = if (isProtectedPart(partId)) decryptedFile(partId, dir) else savedFile(partId, dir)
                file?.let { AttachmentResult.Written(it) } ?: AttachmentResult.Failed
            } catch (_: app.mailcrane.core.AttachmentFailure.AuthenticationRequired) {
                AttachmentResult.NeedsUnlock
            } catch (_: app.mailcrane.core.AttachmentFailure.KeysUnavailable) {
                AttachmentResult.KeysUnavailable
            } catch (_: app.mailcrane.core.AttachmentFailure) {
                AttachmentResult.Failed
            }

        private suspend fun savedFile(
            partId: String,
            dir: java.io.File,
        ): java.io.File {
            dir.mkdirs()
            return java.io.File(core.saveAttachment(messageId, partId, dir.path))
        }

        // The save is a blocking call that cancelling doesn't stop, so the message can close while it
        // writes. A close moves on to a new folder: a save that ends in an old one deletes it again.
        private suspend fun decryptedFile(
            partId: String,
            dir: java.io.File,
        ): java.io.File? {
            val folder = java.io.File(protectedAttachmentRoot(dir), decryptedFolderName)
            decryptedDir = folder
            val file = savedFile(partId, folder)
            if (folder.name == decryptedFolderName) return file
            withContext(Dispatchers.IO) { folder.deleteRecursively() }
            return null
        }

        /** The body page's load count for a read publishing now: one more if an image was refused while closed. */
        private fun pageLoadAfterRead(): Int {
            val pageLoad = (_state.value as? MessageState.Ready)?.pageLoad ?: 0
            return if (refusedWhileClosed.getAndSet(false)) pageLoad + 1 else pageLoad
        }

        /**
         * Deletes the decrypted attachments this screen wrote (#526), off the main thread, and has the core drop
         * the decrypted copy it keeps while the message is read (#1514), through [release] (off the main thread
         * too). Called when the message leaves the screen: the view model can outlive that, kept by the
         * mailbox's back-stack entry. A viewer still reading one of them loses it; plaintext on disk is the
         * worse outcome. Opened again, the message is decrypted again. On a rotation ([keepOpened]) the core keeps
         * its copy: the new screen reads the message again straight away, maybe after the key's unlock window.
         */
        fun closeDecryptedAttachments(
            keepOpened: Boolean = false,
            release: (() -> Unit) -> Unit = { work -> Thread(work).start() },
            delete: (java.io.File) -> Unit = { f -> Thread { f.deleteRecursively() }.start() },
        ) {
            val id = messageId
            // Set before the drop, so a request that sees the new open also sees the close. A rotation keeps the
            // message open: the new screen asks for its images straight away.
            if (!keepOpened) inlineClosed = true
            dropInlineParts()
            if (!keepOpened) release { core.closeMessage(id) }
            decryptedFolderName =
                java.util.UUID
                    .randomUUID()
                    .toString()
            val folder = decryptedDir ?: return
            decryptedDir = null
            // A rotation also closes: a dialog waiting for a file in this folder must not outlive it (#1547 review).
            _pendingOpen.update { p -> if (p != null && p.file.startsWith(folder)) null else p }
            // So must an open waiting for the screen to start again: it would hand a viewer a deleted file
            // (#2137 review).
            effects.drop { it is MessageEffect.OpenAttachment && it.file.startsWith(folder) }
            delete(folder)
        }

        /**
         * The user tapped [attachment] (#1264): saves it into [dir], then either hands it to the screen to open
         * ([MessageEffect.OpenAttachment]) or, when the core says a file like this asks first, sets
         * [pendingOpen] for the dialog. Runs in this view model's scope, so a rotation while it saves loses
         * nothing. Ignored while another save or check runs, or a dialog or screen-lock prompt is showing: a double
         * tap writes one file and shows one dialog or prompt. A key that opens only after the screen lock asks for
         * it ([unlock]) and saves again once it's unlocked (#2764), holding the tap's guard meanwhile.
         */
        fun openAttachment(
            attachment: AttachmentInfo,
            dir: java.io.File,
        ) {
            if (_pendingOpen.value != null || _unlock.value != null) return
            if (!openingAttachment.compareAndSet(false, true)) return
            open(attachment, dir, afterUnlock = false)
        }

        private fun open(
            attachment: AttachmentInfo,
            dir: java.io.File,
            afterUnlock: Boolean,
        ) {
            val generation = openGeneration.get()
            viewModelScope.launch {
                var prompting = false
                try {
                    val result = writeForScreen(attachment, dir, generation) ?: return@launch
                    val file = (result as? AttachmentResult.Written)?.file
                    when {
                        result == AttachmentResult.NeedsUnlock && afterUnlock -> effects.post(MessageEffect.StillLocked)
                        // One prompt at a time: with another one up (the body's Unlock, a Save as) it says so.
                        result == AttachmentResult.NeedsUnlock ->
                            if (askUnlock(UnlockPurpose.Open(attachment, dir))) {
                                prompting = true
                            } else {
                                effects.post(MessageEffect.AttachmentNeedsUnlock)
                            }
                        result == AttachmentResult.KeysUnavailable ->
                            effects.post(MessageEffect.AttachmentKeysUnavailable)
                        file == null -> effects.post(MessageEffect.AttachmentCantOpen)
                        core.attachmentAsksFirst(attachment.name, file.name, attachment.mimeType) ->
                            _pendingOpen.value = PendingOpen(file, attachment.name, attachment.mimeType)
                        else -> effects.post(MessageEffect.OpenAttachment(file, attachment.mimeType))
                    }
                } finally {
                    // Not if the screen was left meanwhile: that reset it, and a new tap may be running. Nor while
                    // the prompt is up: its answer frees it (#2764).
                    if (!prompting && generation == openGeneration.get()) openingAttachment.set(false)
                }
            }
        }

        /**
         * Writes [attachment] into [dir] for this visit of the screen ([generation]), or null once the screen was
         * left for good while the (uncancellable) save ran: nothing happens on a later visit without a new tap, and
         * the copy goes (#1547 review).
         */
        private suspend fun CoroutineScope.writeForScreen(
            attachment: AttachmentInfo,
            dir: java.io.File,
            generation: Int,
        ): AttachmentResult? {
            val folder = decryptedFolderName
            var result = attachmentFile(attachment.partId, dir)
            // A rotation moved the decrypted files to a new folder while this one saved, deleting its copy:
            // the screen is still there, so it saves again into the new one (#2009 self-review).
            val moved = folder != decryptedFolderName
            if (result == AttachmentResult.Failed && moved && generation == openGeneration.get() && isActive) {
                result = attachmentFile(attachment.partId, dir)
            }
            if (generation != openGeneration.get() || !isActive) {
                (result as? AttachmentResult.Written)?.file?.let { f -> Thread { f.delete() }.start() }
                return null
            }
            return result
        }

        /**
         * Save as (#2764): writes [attachment] into [dir] and copies it into the document [target] the user picked. A
         * key that opens only after the screen lock asks for it and saves again once it's unlocked. Whenever nothing
         * is copied (a failure, a cancelled prompt, the screen left or this view model cleared meanwhile), [target]
         * is removed, so no empty document claims to be the attachment.
         */
        fun saveAttachment(
            attachment: AttachmentInfo,
            dir: java.io.File,
            target: SaveTarget,
        ) = save(attachment, dir, target, afterUnlock = false)

        private fun save(
            attachment: AttachmentInfo,
            dir: java.io.File,
            target: SaveTarget,
            afterUnlock: Boolean,
        ) {
            val generation = openGeneration.get()
            viewModelScope.launch {
                // The document is the prompt's once it's asked for: its answer removes it or saves again.
                var kept = false
                try {
                    val folder = decryptedFolderName
                    // Left for good meanwhile: nothing is copied, and the document goes.
                    var result = writeForScreen(attachment, dir, generation) ?: return@launch
                    var copied = (result as? AttachmentResult.Written)?.let { target.copy(it.file) }
                    // A rotation deleted the decrypted copy before it was read: written again into the new folder
                    // and copied once more, as an open does (#2764 review).
                    if (copied == false && folder != decryptedFolderName) {
                        result = writeForScreen(attachment, dir, generation) ?: return@launch
                        copied = (result as? AttachmentResult.Written)?.let { target.copy(it.file) }
                    }
                    when {
                        copied == true -> {
                            kept = true
                            effects.post(MessageEffect.AttachmentSaved)
                        }
                        result == AttachmentResult.NeedsUnlock && afterUnlock -> effects.post(MessageEffect.StillLocked)
                        // One prompt at a time: a second Save as while one is up says so rather than prompting again.
                        result == AttachmentResult.NeedsUnlock ->
                            if (askUnlock(UnlockPurpose.Save(attachment, dir, target))) {
                                kept = true
                            } else {
                                effects.post(MessageEffect.AttachmentNotSaved(SaveRefusal.NEEDS_UNLOCK))
                            }
                        result == AttachmentResult.KeysUnavailable ->
                            effects.post(MessageEffect.AttachmentNotSaved(SaveRefusal.KEYS_UNAVAILABLE))
                        else -> effects.post(MessageEffect.AttachmentNotSaved(SaveRefusal.FAILED))
                    }
                } finally {
                    if (!kept) withContext(NonCancellable) { target.remove() }
                }
            }
        }

        /** Removes Save as's [target] (#2764), even once this view model is cleared. */
        private fun removeLater(target: SaveTarget) {
            viewModelScope.launch(NonCancellable) { target.remove() }
        }

        /**
         * Drops the prompt waiting to show or be answered (the screen left for good): a Save as's document goes, and a
         * prompt shown with no answer to come no longer keeps the app lock from locking (#2777 review).
         */
        private fun dropUnlock() {
            forgetUnanswered()
            paused.get()?.let { endPause(it.seq, ok = false) }
            val unlock = _unlock.getAndUpdate { null } ?: return
            (unlock.purpose as? UnlockPurpose.Save)?.let { removeLater(it.target) }
        }

        /**
         * The screen shows the prompt [seq] now (#2777 review): the app lock is held off until it ends, and an older
         * prompt's answer can't come any more (the library hands one prompt's answer at a time), so a Save as left
         * waiting for it loses its document. Not before: a prompt refused because another is up leaves that one's.
         */
        fun promptShown(seq: Long) {
            forgetUnanswered()
            val pause = Pause(seq)
            appLock.holdFor(pause)
            // An older one of ours whose answer can't come any more lets go, after this one holds the lock off.
            paused.getAndSet(pause)?.let { appLock.releaseFor(it, success = false) }
        }

        /** Ends the app-lock pause if the prompt [seq] still holds it: once per prompt. */
        private fun endPause(
            seq: Long,
            ok: Boolean,
        ) {
            val pause = paused.get()?.takeIf { it.seq == seq } ?: return
            if (paused.compareAndSet(pause, null)) appLock.releaseFor(pause, ok)
        }

        /** No answer can come for the [unanswered] prompt any more: a Save as's document goes. */
        private fun forgetUnanswered() {
            val request = unanswered.getAndSet(null) ?: return
            (request.purpose as? UnlockPurpose.Save)?.let { removeLater(it.target) }
        }

        /**
         * Whether the screen should show the prompt [seq] (#2764): true the first time. A screen re-created while it
         * shows (a rotation) gets false and listens for the shown prompt's answer instead.
         */
        fun firstShow(seq: Long): Boolean = unlockShown.getAndSet(seq) != seq

        /**
         * The crypto banner's Unlock (#2764): the body's key opens only after the screen lock. Prompts, and reads the
         * message again once it's unlocked. Ignored while a prompt is up.
         */
        fun unlockBody() {
            askUnlock(UnlockPurpose.Body)
        }

        /** Asks the screen for the screen lock for [purpose], unless a prompt is up already: then false. */
        private fun askUnlock(purpose: UnlockPurpose): Boolean {
            val request = UnlockRequest(unlockSeq.incrementAndGet(), purpose)
            return _unlock.compareAndSet(null, request)
        }

        /** Takes the prompt [seq] if it's still the one waiting: a late answer for one dropped since does nothing. */
        private fun takeUnlock(seq: Long): UnlockRequest? {
            val request = _unlock.value ?: return null
            if (request.seq != seq || !_unlock.compareAndSet(request, null)) return null
            return request
        }

        /**
         * The prompt [seq] was answered (#2764): [ok] retries what asked for it once; a cancel says the attachment
         * needs the screen lock (the body's banner keeps its Unlock). An answer for a prompt the screen already
         * counted as closed ([unlockClosed]) still counts (#2777 review): a success retries, a cancel removes a Save
         * as's document, and either says nothing more. The app lock's pause ends with the first answer that ends it
         * ([endPause]). True if the answer counted: false for a stale one.
         */
        fun unlockDone(
            seq: Long,
            ok: Boolean,
        ): Boolean {
            endPause(seq, ok)
            val request = takeUnlock(seq) ?: return lateAnswer(seq, ok)
            when (val purpose = request.purpose) {
                is UnlockPurpose.Open ->
                    if (ok) {
                        open(purpose.attachment, purpose.dir, afterUnlock = true)
                    } else {
                        openingAttachment.set(false)
                        effects.post(MessageEffect.AttachmentNeedsUnlock)
                    }
                is UnlockPurpose.Save ->
                    if (ok) {
                        save(purpose.attachment, purpose.dir, purpose.target, afterUnlock = true)
                    } else {
                        removeLater(purpose.target)
                        effects.post(MessageEffect.AttachmentNotSaved(SaveRefusal.NEEDS_UNLOCK))
                    }
                UnlockPurpose.Body ->
                    if (ok) {
                        bodyUnlocked.set(true)
                        reloadKept()
                    }
            }
            return true
        }

        /**
         * The prompt [seq] closed with no answer reaching the screen (#2777 QA: Back on the system PIN screen): it
         * says what a cancel says and frees the next tap, but keeps a Save as's document until the real answer comes
         * ([unlockDone]) or can't any more (another prompt, the screen left). False if [seq] was answered already, or
         * isn't the prompt waiting. The app lock's pause ends here only for a prompt [seen] up and closed: one that
         * never took the focus may still show, and its answer ends it (#2777 review).
         */
        fun unlockClosed(
            seq: Long,
            seen: Boolean = true,
        ): Boolean {
            val request = takeUnlock(seq) ?: return false
            if (seen) {
                endPause(seq, ok = false)
            } else {
                // Not for good: one whose answer never comes would keep the app lock off while the reader is open.
                viewModelScope.launch {
                    delay(PROMPT_UNSEEN_PAUSE_MS)
                    endPause(seq, ok = false)
                }
            }
            unanswered.set(request)
            when (val purpose = request.purpose) {
                is UnlockPurpose.Open -> {
                    openingAttachment.set(false)
                    effects.post(MessageEffect.AttachmentNeedsUnlock)
                }
                is UnlockPurpose.Save -> {
                    effects.post(MessageEffect.AttachmentNotSaved(SaveRefusal.NEEDS_UNLOCK))
                    purpose.target.promptClosed()
                }
                UnlockPurpose.Body -> Unit
            }
            return true
        }

        /** The real answer for the [unanswered] prompt [seq], if that's the one: see [unlockDone]. */
        private fun lateAnswer(
            seq: Long,
            ok: Boolean,
        ): Boolean {
            val request = unanswered.get()?.takeIf { it.seq == seq } ?: return false
            if (!unanswered.compareAndSet(request, null)) return false
            when (val purpose = request.purpose) {
                // Not while another tap's save runs: that one reads the key unlocked now.
                is UnlockPurpose.Open ->
                    if (ok && _unlock.value == null && openingAttachment.compareAndSet(false, true)) {
                        open(purpose.attachment, purpose.dir, afterUnlock = true)
                    }
                is UnlockPurpose.Save ->
                    if (ok) {
                        save(purpose.attachment, purpose.dir, purpose.target, afterUnlock = true)
                    } else {
                        removeLater(purpose.target)
                    }
                UnlockPurpose.Body ->
                    if (ok) {
                        bodyUnlocked.set(true)
                        reloadKept()
                    }
            }
            return true
        }

        /**
         * The prompt [seq] wasn't shown because another message's prompt is up (#2777 review): the tap is undone, and
         * the screen says to finish that one first, the body's Unlock included.
         */
        fun unlockRefused(seq: Long) {
            val request = takeUnlock(seq) ?: return
            when (val purpose = request.purpose) {
                is UnlockPurpose.Open -> openingAttachment.set(false)
                is UnlockPurpose.Save -> removeLater(purpose.target)
                UnlockPurpose.Body -> Unit
            }
            effects.post(MessageEffect.UnlockBusy)
        }

        /** The prompt [seq] couldn't be shown: the device has no screen lock (#2764). */
        fun unlockUnavailable(seq: Long) {
            val request = takeUnlock(seq) ?: return
            when (val purpose = request.purpose) {
                is UnlockPurpose.Open -> {
                    openingAttachment.set(false)
                    effects.post(MessageEffect.ScreenLockMissing)
                }
                is UnlockPurpose.Save -> {
                    removeLater(purpose.target)
                    effects.post(MessageEffect.AttachmentNotSaved(SaveRefusal.NO_SCREEN_LOCK))
                }
                UnlockPurpose.Body -> effects.post(MessageEffect.ScreenLockMissing)
            }
        }

        /** The user said Open in the dialog: the screen opens the file, which stays for the other app to read. */
        fun confirmOpen() {
            val pending = _pendingOpen.getAndUpdate { null } ?: return
            effects.post(MessageEffect.OpenAttachment(pending.file, pending.mimeType))
        }

        /**
         * The user said no, or tapped outside the dialog: the copy written for the check is deleted, through
         * [delete] (off the main thread unless a test says otherwise).
         */
        fun cancelOpen(delete: (java.io.File) -> Unit = { f -> Thread { f.delete() }.start() }) {
            val pending = _pendingOpen.getAndUpdate { null } ?: return
            delete(pending.file)
        }

        override fun onCleared() {
            dropUnlock()
            closeDecryptedAttachments()
            // The screen is gone with its dialog: the copy written for the check goes too.
            cancelOpen()
        }

        /** Sets ([on]) or clears colour flag [flag] (#262); the screen shows the new state at once. */
        fun setColourFlag(
            flag: ColourFlag,
            on: Boolean,
        ) {
            val ready = _state.value as? MessageState.Ready ?: return
            val before = ready.message.colourFlags
            val after = if (on) (before + flag).distinct().sortedBy { it.ordinal } else before - flag
            if (after == before) return
            _state.value = ready.copy(message = ready.message.copy(colourFlags = after))
            act(MessageAction.ColourFlag(flag, on), close = null) {
                // Refused: this colour only goes back; another change made meanwhile stays.
                (_state.value as? MessageState.Ready)?.let {
                    val now = it.message.colourFlags
                    val reverted = if (on) now - flag else (now + flag).distinct().sortedBy { f -> f.ordinal }
                    _state.value = it.copy(message = it.message.copy(colourFlags = reverted))
                }
            }
        }

        /** Flags or unflags the message; the screen shows the new state at once. */
        fun toggleFlag() {
            val ready = _state.value as? MessageState.Ready ?: return
            val flagged = !ready.message.isFlagged
            _state.value = ready.copy(message = ready.message.copy(isFlagged = flagged))
            act(if (flagged) MessageAction.Flag else MessageAction.Unflag, close = null) {
                // Refused: show the flag as it was.
                (_state.value as? MessageState.Ready)?.let {
                    _state.value = it.copy(message = it.message.copy(isFlagged = !flagged))
                }
            }
        }

        private fun act(
            action: MessageAction,
            // Given the id acted on, so the effect names it (#1025).
            close: ((Long) -> MessageEffect)?,
            onRefused: () -> Unit = {},
        ) {
            // The message acted on, read once: a reload following a move can change it meanwhile (#1025 self-review).
            val id = messageId
            val effect = close?.invoke(id)
            // Nothing else that closes the message while an Archive, Delete or Move is on its way: the list's
            // Undo takes back the newest action, which would then be the wrong one (#1040 review).
            if (effect != null && leaving) return
            if (effect is MessageEffect.Left) leaving = true
            viewModelScope.launch {
                try {
                    if (action is MessageAction.ColourFlag) {
                        colourOrder.withLock { core.applyAction(id, action) }
                    } else {
                        core.applyAction(id, action)
                    }
                    if (effect != null) effects.post(effect)
                } catch (e: ActionFailure) {
                    if (effect is MessageEffect.Left) leaving = false
                    onRefused()
                    refused(e)
                }
            }
        }

        /** Says why the core refused an action. */
        private suspend fun refused(e: ActionFailure) {
            val reason =
                when (e) {
                    is ActionFailure.NoArchiveFolder -> ActionRefusal.NO_ARCHIVE_FOLDER
                    is ActionFailure.AlreadyArchived -> ActionRefusal.ALREADY_ARCHIVED
                    is ActionFailure.Waking -> ActionRefusal.LEAVING_WHILE_WAKING
                    else -> ActionRefusal.FAILED
                }
            // Waking: the message now shows as waking, with these actions disabled until it lands.
            if (e is ActionFailure.Waking) snoozeRefresh.trySend(Unit)
            effects.post(MessageEffect.ActionRefused(reason))
        }

        /**
         * The link to open for a tapped [url]: without tracking parameters when the setting is on. The
         * setting is read here, not from a state with a default, so a tap right after a cold start
         * follows what the user chose (#696).
         */
        suspend fun linkToOpen(url: String): String = if (settings.cleanLinks.first()) linkCleaner.clean(url) else url

        /**
         * The user tapped [url]. `mailto:` opens at once. A web link opens at once too, unless the
         * core found a warning or the setting asks for confirmation (HTML messages only): then it
         * waits in [linkPreview] until [openPreviewedLink]. Plain-text messages only stop for a
         * link that hides its real host (IP address, user info, mixed script). Any web link over
         * [MAX_WEB_LINK_CHARS] stops too, and never opens (#3127).
         */
        fun onLinkTapped(url: String) {
            val body = (_state.value as? MessageState.Ready)?.message?.body
            // The settings are read at the tap, never a default (#696). One tap at a time: a newer tap
            // replaces one still waiting for them (mailto too, so taps never come out of order), and
            // [onHidden] drops it, so a link can't open by itself later, after the user has left.
            linkTap?.cancel()
            linkTap =
                viewModelScope.launch {
                    decideLink(url, body)
                }
        }

        /**
         * The screen no longer shows this message: a tap still waiting for the settings is dropped. [leftForGood] (not
         * a rotation) also drops a link, page or navigation decided but not acted on yet: it opens nothing once the
         * user has left (#696, #1149).
         */
        fun onHidden(leftForGood: Boolean = true) {
            linkTap?.cancel()
            linkTap = null
            if (leftForGood) {
                effects.drop { it.onlyOnce }
                closeBlockSheet()
                // The dialog and a save under way go with the screen, as they did when they were its own
                // state; a rotation keeps both (#1547 review).
                openGeneration.incrementAndGet()
                openingAttachment.set(false)
                // A screen-lock prompt too: its late answer retries nothing, and a Save as's document goes (#2764).
                dropUnlock()
                // A Share or Print still reading drops its answer (#1407 review): the next visit's tap works.
                sharing.free()
                printing.free()
                cancelOpen()
                holdRemote()
            }
            // Left with "Delete for good?" up: the question goes with the screen (#1088 review).
            _confirmForGood.value = null
            askedAbout = null
        }

        private suspend fun decideLink(
            url: String,
            body: MessageBody?,
        ) {
            val scheme = url.substringBefore(':', "").lowercase()
            if (scheme != "http" && scheme != "https") {
                if (scheme == "mailto") effects.post(MessageEffect.OpenLink(url))
                return
            }
            val target = linkToOpen(url)
            val check = linkChecker.check(url, target, (body as? MessageBody.Html)?.links.orEmpty())
            // A link too long to hand to the browser always stops, whatever the body (#3127): the preview says why.
            val stop =
                tooLongToOpen(target) ||
                    when (body) {
                        is MessageBody.Html -> settings.confirmLinks.first() || check.warnings.isNotEmpty()
                        else -> check.warnings.any { it.hidesHost() }
                    }
            if (stop) {
                _linkPreview.value = LinkPreview(target, check)
            } else {
                effects.post(MessageEffect.OpenLink(target))
            }
        }

        /** The user tapped Open in the preview. Unsupported links never open, nor do links too long to (#3127). */
        fun openPreviewedLink() {
            val preview = _linkPreview.getAndUpdate { null } ?: return
            if (LinkWarning.UnsupportedScheme !in preview.check.warnings && !preview.tooLong) {
                effects.post(MessageEffect.OpenLink(preview.url))
            }
        }

        /** The user cancelled the preview, or copied the link. */
        fun dismissLinkPreview() {
            _linkPreview.value = null
        }

        /**
         * Serves `mailcrane-cid:` images. Called on the web view's background threads, several at once: the first
         * request reads every inline image of the message in one core call, the others wait for it, and later ones
         * are served from that map until the message is reloaded or closed (#1377). When the body isn't downloaded
         * or the core fails, the requests that waited for that read get nothing too, and a later one asks again. An
         * image the core left out for its size is read alone and never kept, so at most the core's cap is held. After a close, and for a request that a reload or close overtook while it waited, nothing is read or
         * kept: its page is gone, and reading would hold (decrypted) images after the close.
         */
        fun inlinePart(contentId: String): InlinePart? {
            val id = messageId
            val open = inlineOpen.get()
            if (inlineClosed) {
                refusedWhileClosed.set(true)
                return null
            }
            val parts = inlinePartsFor(id, open)?.parts ?: return overtaken(open)
            if (contentId !in parts) return null
            return parts[contentId] ?: largeInlinePart(id, open, contentId) ?: overtaken(open)
        }

        /**
         * Nothing for a request a reload or close overtook (#1612 self-review): if the message is open again, the
         * card that kept its page (a conversation card scrolled back) loads it once more after the read, as for a
         * request refused while closed, so its image isn't left broken.
         */
        private fun overtaken(open: Long): InlinePart? {
            if (inlineOpen.get() != open) refusedWhileClosed.set(true)
            return null
        }

        /** This open's images, read once for every request; null when a close or reload overtook the request. */
        private fun inlinePartsFor(
            id: Long,
            open: Long,
        ): InlineParts? {
            val readsBefore = inlineReads.get()
            inlineParts.get()?.takeIf { it.messageId == id && it.open == open }?.let { return it }
            synchronized(inlineLoad) {
                if (!stillOpen(id, open)) return null
                inlineParts.get()?.takeIf { it.messageId == id && it.open == open }?.let { return it }
                // A read that ran while this request waited found nothing: shared, never repeated one after another.
                inlineMissed
                    ?.takeIf { it.messageId == id && it.open == open && it.read > readsBefore }
                    ?.let { return it }
                val parts =
                    try {
                        core.inlineParts(id)
                    } catch (_: SyncFailure.Failed) {
                        null
                    }
                val read = InlineParts(id, open, parts, inlineReads.incrementAndGet())
                if (parts == null) inlineMissed = read else keepInlineParts(read)
                return read
            }
        }

        /**
         * An image [MessageCore.inlineParts] left out for its size (#1377 review): read alone for this request and
         * not kept, as holding it is what the core's cap prevents.
         */
        private fun largeInlinePart(
            id: Long,
            open: Long,
            contentId: String,
        ): InlinePart? {
            if (!stillOpen(id, open)) return null
            return try {
                core.inlinePart(id, contentId)
            } catch (_: SyncFailure.Failed) {
                null
            }
        }

        /** No close, reload or followed move came since a request read [open] for message [id]. */
        private fun stillOpen(
            id: Long,
            open: Long,
        ) = !inlineClosed && inlineOpen.get() == open && messageId == id

        /**
         * Keeps [read] unless a close, a reload or a followed move came while the core read: those may be another
         * open's images, or none may be kept. Checked again after storing, as [dropInlineParts] doesn't wait for
         * the lock.
         */
        private fun keepInlineParts(read: InlineParts) {
            if (!stillOpen(read.messageId, read.open)) return
            inlineParts.set(read)
            if (!stillOpen(read.messageId, read.open)) inlineParts.compareAndSet(read, null)
        }

        /** Forgets the inline images read: the message is reloaded or closed. Never waits for a read under way. */
        private fun dropInlineParts() {
            inlineOpen.incrementAndGet()
            inlineParts.set(null)
        }

        /**
         * Marks [message] read in the core. True only if this call marked it: false when it's read already,
         * another call is marking it, or the core failed. A call that fails or is cancelled (a reload while it
         * runs) allows another try.
         */
        private suspend fun markRead(message: MessageDetail): Boolean {
            if (message.isSeen || markedRead) return false
            markedRead = true
            var done = false
            try {
                core.markRead(messageId)
                done = true
            } catch (_: SyncFailure.Failed) {
                // Only the unread dot stays; the message is shown either way.
            } finally {
                if (!done) markedRead = false
            }
            return done
        }
    }

/** Whether [message]'s body still waits for the screen lock (#2764 review). */
private fun stillLocked(message: app.mailcrane.core.MessageDetail): Boolean =
    (message.crypto?.encryption as? app.mailcrane.core.CryptoEncryption.CannotDecrypt)?.reason ==
        app.mailcrane.core.CannotDecryptReason.AUTHENTICATION_REQUIRED

private fun LinkWarning.hidesHost(): Boolean =
    this == LinkWarning.IpAddress ||
        this == LinkWarning.UserInfo ||
        this == LinkWarning.MixedScript ||
        this == LinkWarning.LookalikeHost

/**
 * One of Share or Print, taken by a tap until its sheet or dialog has come and gone (#1407 QA case 10): reading,
 * then shown (asked for), then away (the screen went behind it); the screen coming back frees it. A tap while taken
 * does nothing, so two quick taps open one sheet and one Back closes it.
 *
 * Two follow-ups (#1833). The guard knows whether the screen is paused: one asked for while the screen is already
 * paused (multi-window, a system dialog) goes straight to away, as no further pause comes to move it, so the next
 * resume frees it. And Print has a loading stage between reading and shown, which a pause and resume leave alone: the
 * off-screen page is still loading, and a second tap then would start a second job. [dialogOpened] ends it.
 */
private class SheetGuard {
    private enum class Stage { FREE, READING, LOADING, SHOWN, AWAY }

    private val stage = AtomicReference(Stage.FREE)
    private val screenPaused = AtomicBoolean(false)
    private val screenStopped = AtomicBoolean(false)

    fun take(): Boolean = stage.compareAndSet(Stage.FREE, Stage.READING)

    fun held(): Boolean = stage.get() != Stage.FREE

    fun shown(): Boolean = settle(Stage.READING)

    /** Print is asked for: its page loads before the dialog opens. A pause and resume leave this stage alone. */
    fun loading(): Boolean = stage.compareAndSet(Stage.READING, Stage.LOADING)

    /** Print's dialog was asked for: shown, or away when the screen is paused. */
    fun dialogOpened(): Boolean = settle(Stage.LOADING)

    /** [from] to shown, or away when the screen is paused (and free again if it resumed meanwhile). */
    private fun settle(from: Stage): Boolean {
        if (!stage.compareAndSet(from, Stage.SHOWN)) return false
        // Stopped (Home) differs from paused but started (multi-window, a system dialog): a stopped screen's sheet
        // opens only after its ON_START and ON_RESUME, so the guard stays shown until the sheet's own pause (#1833).
        val awayNow = screenPaused.get() && !screenStopped.get()
        if (awayNow && stage.compareAndSet(Stage.SHOWN, Stage.AWAY) && !screenPaused.get()) {
            // Resumed between the two reads: the sheet is gone already, and no resume is left to free it.
            stage.compareAndSet(Stage.AWAY, Stage.FREE)
        }
        return true
    }

    fun paused() {
        screenPaused.set(true)
        stage.compareAndSet(Stage.SHOWN, Stage.AWAY)
    }

    fun stopped() = screenStopped.set(true)

    fun started() = screenStopped.set(false)

    fun resumed() {
        screenPaused.set(false)
        stage.compareAndSet(Stage.AWAY, Stage.FREE)
    }

    fun free() = stage.set(Stage.FREE)
}

/** Failures that pass on their own: a card kept on screen keeps its page through them (#2007, #2137 review). */
private val PASSING_KINDS =
    setOf(
        SyncErrorKind.NETWORK,
        SyncErrorKind.TIMEOUT,
        SyncErrorKind.BUSY,
        SyncErrorKind.STORAGE,
    )
