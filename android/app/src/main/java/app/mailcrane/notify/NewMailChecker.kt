package app.mailcrane.notify

import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ProcessLifecycleOwner
import app.mailcrane.core.CoreEvent
import app.mailcrane.core.MailboxCore
import app.mailcrane.core.NewMailNotification
import app.mailcrane.core.NotificationsCore
import app.mailcrane.core.SyncFailure
import app.mailcrane.settings.AppSettings
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.FlowPreview
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.debounce
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import javax.inject.Inject
import javax.inject.Singleton

/**
 * Turns new mail into notifications (M4-05). Live updates (in the app, or always-on in the
 * background) report changes as events; this asks the core what's new after each and shows it.
 * The workers run their background sync through [takeAndShow].
 *
 * New mail is only shown when the app isn't on screen and notifications are on. Either way [show]
 * then acknowledges it to the core, so it's never notified later; mail whose caller is cancelled or
 * killed before that comes back on the next take (#1350).
 */
@Singleton
class NewMailChecker internal constructor(
    private val events: Flow<CoreEvent>,
    private val core: NotificationsCore,
    private val settings: AppSettings,
    private val post: (List<NewMailNotification>, Boolean) -> Unit,
    private val inForeground: suspend () -> Boolean,
) {
    @Inject
    constructor(
        mailbox: MailboxCore,
        core: NotificationsCore,
        notifier: MailNotifier,
        settings: AppSettings,
    ) : this(mailbox.events, core, settings, notifier::post, ::processInForeground)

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
    }

    /** Takes what the core has stored as new and shows it. */
    suspend fun checkStored() {
        try {
            takeAndShow { core.takeNewMail() }
        } catch (_: SyncFailure) {
            // The database failed; the next change tries again.
        }
    }

    /**
     * Takes new mail with [take] and [show]s it, one take at a time: two takes before either ack
     * would both get the same mail and post it twice (#1350). The workers pass their background
     * sync here. @throws SyncFailure from [take]
     */
    suspend fun takeAndShow(take: suspend () -> List<NewMailNotification>) {
        serial.withLock { show(take()) }
    }

    /**
     * Shows [mail] unless the app is on screen or notifications are off, then acknowledges it either
     * way. Cancelled before that, nothing is acknowledged and the next take returns it again.
     */
    suspend fun show(mail: List<NewMailNotification>) {
        if (mail.isEmpty()) return
        if (settings.notificationsEnabled.first() && !inForeground()) {
            val hide = settings.hideContentOutsideApp.first() || settings.appLockEnabled.first()
            post(mail, hide)
        }
        // Only the short ack is non-cancellable: posted (or deliberately skipped) means done.
        withContext(NonCancellable) {
            try {
                core.ackNewMail(mail.map { it.messageId })
            } catch (_: SyncFailure) {
                // The database failed; the mail comes back on a later take, at most twice more.
            }
        }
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
