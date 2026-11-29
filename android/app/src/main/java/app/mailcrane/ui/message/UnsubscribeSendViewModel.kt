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
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.CancellationException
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
    ) : ViewModel() {
        /** Sends [prefill] from [accountId]; [onDone] gets the result, or null when nothing was sent. */
        fun send(
            accountId: Long,
            prefill: ComposePrefill,
            onDone: (ComposeResult?) -> Unit,
        ) {
            viewModelScope.launch { onDone(sendNow(accountId, prefill)) }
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
                    subject = prefill.subject.ifBlank { "unsubscribe" },
                    bodyText = prefill.body,
                )
            return try {
                val delay = settings.undoSendSeconds.first()
                if (delay > 0) {
                    // Before the call: the outbox's wait starts inside it (#679 review).
                    val sentAt = clock.now()
                    ComposeResult.Undoable(core.enqueueWithDelay(draft, delay), delay, sentAt)
                } else {
                    val sent = core.send(draft)
                    if (sent.queued) ComposeResult.Queued else ComposeResult.Sent(sent.rejected)
                }
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                null
            }
        }
    }
