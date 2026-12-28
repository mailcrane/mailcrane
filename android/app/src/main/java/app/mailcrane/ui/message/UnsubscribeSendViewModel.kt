package app.mailcrane.ui.message

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import app.mailcrane.core.ComposeCore
import app.mailcrane.core.ComposeDraft
import app.mailcrane.core.Priority
import app.mailcrane.settings.AppSettings
import app.mailcrane.ui.components.UndoClock
import app.mailcrane.ui.compose.ComposePrefill
import app.mailcrane.ui.compose.ComposeResult
import app.mailcrane.ui.compose.toComposeResult
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import javax.inject.Inject

/**
 * Sends an unsubscribe email straight away, from the confirm dialog's Send (#1057): through the outbox as compose
 * sends, so Undo send applies when it's on, and the result is the one compose gives (Undoable, Sent or Queued).
 */
@HiltViewModel
class UnsubscribeSendViewModel
    @Inject
    constructor(
        private val core: ComposeCore,
        private val settings: AppSettings,
        private val clock: UndoClock,
        private val results: UnsubscribeResults,
    ) : ViewModel() {
        /** Messages whose unsubscribe email is on its way. */
        val sending: StateFlow<Set<Long>> = results.sending

        /** Messages whose unsubscribe email went to the outbox or out. */
        val sent: StateFlow<Set<Long>> = results.sent

        /** Messages whose unsubscribe email wasn't sent (#3162). */
        val failed: StateFlow<Set<Long>> = results.failed

        /**
         * Sends [prefill] from [accountId] for message [messageId]; the outcome goes to [UnsubscribeResults], which
         * outlives the screen (#1089 review). One per message at a time, so the list gets one email; another
         * message's send isn't held up by it. [webPage]: the message also offers a web page (#3162), which a failure
         * points to.
         */
        fun send(
            messageId: Long,
            accountId: Long,
            prefill: ComposePrefill,
            webPage: Boolean = false,
        ) {
            if (!results.start(messageId)) return
            viewModelScope.launch {
                var outcome: ComposeResult? = null
                var cutOff = false
                try {
                    outcome = sendNow(accountId, prefill)
                } catch (e: CancellationException) {
                    // The screen went mid-send: the email may still have gone, so not a failed send (#3162 review).
                    cutOff = true
                    throw e
                } finally {
                    results.finish(messageId, outcome, webPage && !cutOff, failed = !cutOff)
                }
            }
        }

        /** [send]'s work: the result, or null when the core refused it. */
        internal suspend fun sendNow(
            accountId: Long,
            prefill: ComposePrefill,
        ): ComposeResult? {
            val draft =
                ComposeDraft(
                    priority = Priority.NORMAL,
                    accountId = accountId,
                    to = listOf(prefill.to),
                    cc = emptyList(),
                    bcc = emptyList(),
                    // Read by the list's server: the same rule as the dialog and compose.
                    subject = unsubscribeSubject(prefill.subject),
                    bodyText = prefill.body,
                )
            return try {
                val delay = settings.undoSendSeconds.first()
                if (delay > 0) {
                    // Before the call: the outbox's wait starts inside it (#679 review).
                    val sentAt = clock.now()
                    ComposeResult.Undoable(core.enqueueWithDelay(draft, delay), delay, sentAt)
                } else {
                    core.send(draft).toComposeResult()
                }
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                null
            }
        }
    }
