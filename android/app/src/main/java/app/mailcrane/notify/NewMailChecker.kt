package app.mailcrane.notify

import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ProcessLifecycleOwner
import app.mailcrane.core.CoreEvent
import app.mailcrane.core.MailboxCore
import app.mailcrane.core.NewMailNotification
import app.mailcrane.core.NotificationsCore
import app.mailcrane.core.ShownNotification
import app.mailcrane.core.SyncFailure
import app.mailcrane.settings.AppSettings
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.FlowPreview
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.debounce
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import javax.inject.Inject
import javax.inject.Singleton

/**
 * A new-mail notification shown now: the message it is about, its account, and the key the take gave
 * the message (#1454). The core judges it by account and key, which stay when a folder downloaded
 * again gives the message a new row (#1548).
 */
data class ShownMail(
    val messageId: Long,
    val accountId: Long,
    val key: String,
) {
    /** How the core names it. */
    fun named() = ShownNotification(accountId, key)
}

/** The new-mail notifications in the system's shade, as [NewMailChecker] reconciles them (#1454). */
interface NotificationShade {
    /** The new-mail notifications shown now that carry their message id. */
    fun shownMail(): List<ShownMail>

    /**
     * Takes away the notifications of [messageIds], never a summary: a summary cancel takes its
     * children along, so summaries go only through [sweepSummaries]. Safe from any thread. Never
     * throws.
     */
    fun withdraw(messageIds: Collection<Long>)

    /**
     * Takes away each account's summary that has no message notification left under it, except the
     * summaries of [keepSummariesOf] (accounts just posted to, whose new children the system may not
     * list yet). Call it only where nothing is posting meanwhile. Never throws.
     */
    fun sweepSummaries(keepSummariesOf: Set<Long>)

    /**
     * Takes away every notification that shows a sender or Subject: the new-mail ones posted without
     * hideContent, and the "Back from snooze" notices likewise (#2581). Then, as [sweepSummaries] with no
     * account kept, each summary left with no notification under it. Call it only where no new-mail
     * notification is posting meanwhile; a snooze notice posted with content during it is taken away by
     * its own poster, which reads the settings again once posted. Never throws.
     */
    fun withdrawShownContent()
}

/**
 * Turns new mail into notifications (M4-05). Live updates (in the app, or always-on in the
 * background) report changes as events; this asks the core what's new after each and shows it.
 * The workers sync through [syncAndCheck].
 *
 * New mail is only shown when the app isn't on screen and notifications are on. Either way [show]
 * then acknowledges it to the core, so it's never notified later; mail whose caller is cancelled or
 * killed before that comes back on the next take (#1350).
 *
 * After each check, the notifications shown are checked against the store, and the ones whose
 * message is known to be no longer new (read, archived, moved, deleted or snoozed, here or on another
 * device) are withdrawn (#1454).
 */
@Singleton
class NewMailChecker internal constructor(
    private val events: Flow<CoreEvent>,
    private val core: NotificationsCore,
    private val settings: AppSettings,
    private val post: (List<NewMailNotification>, Boolean) -> List<NewMailNotification>,
    private val inForeground: suspend () -> Boolean,
    private val shade: NotificationShade,
) {
    @Inject
    constructor(
        mailbox: MailboxCore,
        core: NotificationsCore,
        notifier: MailNotifier,
        settings: AppSettings,
    ) : this(mailbox.events, core, settings, notifier::post, ::processInForeground, notifier)

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private val serial = Mutex()

    /** Call once from the Application. */
    @OptIn(FlowPreview::class)
    fun start() {
        scope.launch {
            events
                .filter { it is CoreEvent.MessagesChanged }
                .debounce(DEBOUNCE_MS)
                .collect { checkStored() }
        }
        scope.launch { withdrawShownContentWhenHidden() }
    }

    /**
     * Each time the app lock or "Hide message content outside the app" is on, the first value included,
     * takes away the notifications already shown with a sender or Subject (#2581): they were posted while
     * both were off, and a setting read only when posting never reaches them. Under [serial], so a check
     * that read the gate before the change and is posting with content now is swept once it is done, and
     * one after it reads the new gate. Collects until cancelled. Only what the settings file says counts:
     * while it can't be read nothing is swept (#2724 review), as a withdrawn notification's mail was acked
     * and is never posted again, and what is shown was posted while a real read said hiding was off.
     */
    internal suspend fun withdrawShownContentWhenHidden() {
        settings.readContentHidden
            .filterNotNull()
            .distinctUntilChanged()
            .filter { it }
            .collect { serial.withLock { shade.withdrawShownContent() } }
    }

    /**
     * Takes what the core has stored as new and shows it, one take at a time: two takes before either
     * ack would both get the same mail and post it twice (#1350). Then, under the same lock and even
     * when the take failed, withdraws the notifications that are no longer new ([reconcile]).
     */
    suspend fun checkStored() {
        serial.withLock {
            var postedTo = emptySet<Long>()
            try {
                postedTo = show(core.takeNewMail())
            } catch (_: SyncFailure) {
                // The database failed; the next change tries again.
            }
            reconcile(justPosted = postedTo)
        }
    }

    /**
     * Withdraws each shown notification whose message is known to be no longer unread, visible and in
     * its account's inbox (#1454), then every summary left with no notification under it: also one a
     * notification button or a swipe emptied. A message the store doesn't hold now (its folder being
     * downloaded again) keeps its notification (#1548). Asks the core nothing when nothing is shown,
     * and withdraws no message's notification when the store can't be read. The summaries of
     * [justPosted] accounts stay: the system may not list their new children yet, and cancelling a
     * summary would take those with it. Runs under [serial], so nothing posts meanwhile.
     */
    private suspend fun reconcile(justPosted: Set<Long>) {
        val shown = shade.shownMail()
        if (shown.isNotEmpty()) {
            val gone =
                try {
                    core.noLongerNew(shown.map { it.named() }.distinct()).toSet()
                } catch (_: SyncFailure) {
                    emptySet()
                }
            val withdrawn = shown.filter { it.named() in gone }.map { it.messageId }.distinct()
            if (withdrawn.isNotEmpty()) shade.withdraw(withdrawn)
        }
        shade.sweepSummaries(keepSummariesOf = justPosted)
    }

    /**
     * For the workers: syncs every inbox (stopping before [deadlineSeconds]), then [checkStored]. The sync
     * runs outside the lock, so a long one never holds up another check (#1350). A failed sync still
     * shows what is stored.
     */
    suspend fun syncAndCheck(deadlineSeconds: Int) {
        try {
            core.backgroundSync(deadlineSeconds)
        } catch (_: SyncFailure) {
            // Accounts that failed are reported by the core; what is stored is still shown.
        }
        checkStored()
    }

    /**
     * Shows [mail] unless the app is on screen or notifications are off, then acknowledges what was
     * posted or deliberately skipped: mail a revoked permission kept from posting comes back on the
     * next take (#1368). Cancelled before that, nothing is acknowledged and the next take returns it
     * again. Returns the accounts it posted to: none when the app is on screen or notifications are
     * off. When the system doesn't allow notifications at all, [post] hands everything back as
     * skipped, and those accounts count too; the system shows none of them then anyway.
     */
    suspend fun show(mail: List<NewMailNotification>): Set<Long> {
        if (mail.isEmpty()) return emptySet()
        val gate = settings.notificationGate()
        val posting = gate.enabled && !inForeground()
        val handled = if (posting) post(mail, gate.hideContent) else mail
        if (handled.isEmpty()) return emptySet()
        val postedTo = if (posting) handled.map { it.accountId }.toSet() else emptySet()
        // Only the short ack is non-cancellable: posted (or deliberately skipped) means done.
        withContext(NonCancellable) {
            try {
                core.ackNewMail(handled)
            } catch (_: SyncFailure) {
                // The database failed; the mail comes back on a later take, at most twice more.
            }
        }
        return postedTo
    }

    private companion object {
        const val DEBOUNCE_MS = 1_500L
    }
}

private suspend fun processInForeground(): Boolean =
    withContext(Dispatchers.Main.immediate) {
        ProcessLifecycleOwner
            .get()
            .lifecycle.currentState
            .isAtLeast(Lifecycle.State.STARTED)
    }
