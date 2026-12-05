package app.mailcrane.ui.compose

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.core.ComposeCore
import app.mailcrane.core.OutboxEntry
import app.mailcrane.core.OutboxEntryState
import app.mailcrane.core.ScheduledBy
import app.mailcrane.core.UNDO_WINDOW_MS
import app.mailcrane.ui.components.CollectPending
import app.mailcrane.ui.components.MailcraneTopBar
import app.mailcrane.ui.components.PendingEvents
import app.mailcrane.ui.components.RecentKeys
import app.mailcrane.ui.components.UndoClock
import app.mailcrane.ui.components.UndoSnackbarHost
import app.mailcrane.ui.components.dismissShownUndo
import app.mailcrane.ui.components.followUndoOffers
import app.mailcrane.ui.components.showUndo
import app.mailcrane.ui.components.tapThroughFling
import app.mailcrane.work.OutboxChangeFlow
import app.mailcrane.work.SendingAccounts
import dagger.assisted.Assisted
import dagger.assisted.AssistedFactory
import dagger.assisted.AssistedInject
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import app.mailcrane.ui.components.undoTimeLeft as timeLeftOf

/**
 * Undo for an Outbox Delete (#1364): message [outboxId], deleted at [offeredAt] on the [UndoClock]. [sendAt] is its
 * scheduled time, if any, so the restored message still goes out then.
 */
data class OutboxUndoOffer(
    val outboxId: Long,
    val offeredAt: Long,
    val sendAt: Long?,
)

/** The outbox of one account: unsent messages, with Retry (or Send now), Edit and Delete. */
@HiltViewModel(assistedFactory = OutboxViewModel.Factory::class)
class OutboxViewModel
    @AssistedInject
    constructor(
        private val core: ComposeCore,
        @OutboxChangeFlow changes: Flow<@JvmSuppressWildcards Long>,
        @Assisted private val accountId: Long,
        private val clock: UndoClock,
        @SendingAccounts sending: StateFlow<@JvmSuppressWildcards Set<Long>> = MutableStateFlow(emptySet()),
    ) : ViewModel() {
        @AssistedFactory
        interface Factory {
            fun create(accountId: Long): OutboxViewModel
        }

        private val _entries = MutableStateFlow<List<OutboxEntry>>(emptyList())
        val entries: StateFlow<List<OutboxEntry>> = _entries.asStateFlow()

        /** Whether a sender is working on this account's outbox now (#1314): see [isBeingSent]. */
        val sendingNow: StateFlow<Boolean> =
            sending.map { accountId in it }.stateIn(viewModelScope, SharingStarted.Eagerly, accountId in sending.value)

        // Reads started so far, on the main thread only: a read that finishes after a newer one started
        // is dropped, so overlapping reads never leave an older list on screen (#1358).
        private var reads = 0L

        // Rows whose Delete is still on its way to the core, on the main thread only: a read that finishes
        // meanwhile doesn't bring the row back for a moment (#1364).
        private val deleting = mutableSetOf<Long>()

        private val _undo = MutableStateFlow<OutboxUndoOffer?>(null)

        /** The Undo on offer for the last Delete, if any; a newer Delete replaces it, and the older one stands. */
        val undo: StateFlow<OutboxUndoOffer?> = _undo.asStateFlow()

        /** One-off messages, as string resources, held until shown (#1149). */
        val notices = PendingEvents<Int>()

        // The tap's click and the snackbar's coroutine both ask; only the first runs (#1135).
        private val undone = RecentKeys<OutboxUndoOffer>()

        init {
            // The senders' attempts and Sent-copy saves change the queue while the screen is open (#1358).
            viewModelScope.launch { changes.filter { it == accountId }.collect { load() } }
        }

        fun refresh() {
            viewModelScope.launch { load() }
        }

        private suspend fun load() {
            val read = ++reads
            // A failed read (the database busy mid-send, say) keeps the list shown: never a false empty Outbox.
            val list = quietly(null) { core.listOutbox(accountId) } ?: return
            if (read == reads) _entries.value = list.filterNot { it.id in deleting }
        }

        fun retry(id: Long) = act { core.retryOutbox(id) }

        fun sendNow(id: Long) = act { core.sendOutboxNow(id) }

        /**
         * Delete with Undo (#1364): the row goes at once, and the core holds the message, where nothing sends it,
         * for the Undo window. One being sent can't be deleted: no Undo then, but a notice saying so.
         */
        fun delete(id: Long) {
            val entry = _entries.value.firstOrNull { it.id == id }
            // The window runs from the tap (#656).
            val offeredAt = clock.now()
            deleting += id
            _entries.update { list -> list.filterNot { it.id == id } }
            viewModelScope.launch {
                val deleted =
                    quietly(false) {
                        core.deleteOutbox(id)
                        true
                    }
                deleting -= id
                if (deleted) _undo.value = OutboxUndoOffer(id, offeredAt, entry?.sendAt)
                load()
                if (!deleted && _entries.value.any { it.id == id && it.state == OutboxEntryState.SENDING }) {
                    notices.post(R.string.outbox_already_sending)
                }
            }
        }

        /** What is left of [offer]'s Undo window. */
        fun undoTimeLeft(offer: OutboxUndoOffer): Long = timeLeftOf(offer.offeredAt, clock.now(), UNDO_WINDOW_MS)

        /** [offer] has been handled, Undo or not: no screen shows it again. */
        fun offerDone(offer: OutboxUndoOffer) {
            _undo.compareAndSet(offer, null)
        }

        /**
         * Undo for [offer], once however often it's asked: by the tap's click, so a rotation in the same frame
         * can't lose it, and by the snackbar's coroutine (#1135). Not once its window has passed: the delete
         * stands then, and a notice says so.
         */
        fun undoOnce(offer: OutboxUndoOffer) {
            if (!undone.add(offer)) return
            offerDone(offer)
            if (undoTimeLeft(offer) <= 0) {
                notices.post(R.string.outbox_delete_too_late)
                return
            }
            viewModelScope.launch {
                val restored = quietly(false) { core.undoDeleteOutbox(offer.outboxId, offer.sendAt) }
                if (!restored) notices.post(R.string.outbox_delete_too_late)
                load()
            }
        }

        /** Takes the message out of the outbox as a draft; [onDraft] gets the draft id. */
        fun edit(
            id: Long,
            onDraft: (Long) -> Unit,
        ) {
            viewModelScope.launch {
                val draft = quietly(null) { core.editOutbox(id) }
                refresh()
                if (draft != null) onDraft(draft)
            }
        }

        private fun act(block: suspend () -> Unit) {
            viewModelScope.launch {
                quietly(Unit) { block() }
                refresh()
            }
        }

        private suspend fun <T> quietly(
            fallback: T,
            block: suspend () -> T,
        ): T =
            try {
                block()
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                // Busy (being sent right now) or gone; the refreshed list shows what's true.
                fallback
            }
    }

@Composable
fun OutboxScreen(
    accountId: Long,
    onEdit: (Long) -> Unit,
    onBack: () -> Unit,
    viewModel: OutboxViewModel =
        hiltViewModel<OutboxViewModel, OutboxViewModel.Factory>(
            key = "outbox-$accountId",
            creationCallback = { factory -> factory.create(accountId) },
        ),
) {
    LaunchedEffect(viewModel) { viewModel.refresh() }
    val entries by viewModel.entries.collectAsStateWithLifecycle()
    val sendingNow by viewModel.sendingNow.collectAsStateWithLifecycle()
    val snackbar = remember { SnackbarHostState() }
    val resources = LocalResources.current
    // Held until shown, and shown again by the next screen if a rotation cuts one short (#1149).
    CollectPending(viewModel.notices) { snackbar.showSnackbar(resources.getString(it)) }
    // The newest offer only, for what is left of its own window, so a rotation keeps it (#656, #1364).
    LaunchedEffect(viewModel) {
        followUndoOffers(
            offers = viewModel.undo,
            timeLeft = viewModel::undoTimeLeft,
            show = { offer, timeLeft ->
                snackbar.showUndo(
                    resources.getString(R.string.outbox_deleted),
                    resources.getString(R.string.undo_send_undo),
                    timeLeft,
                    offer,
                )
            },
            // Once per offer: the tap's click may have undone it already (#1135).
            onUndo = viewModel::undoOnce,
            onDone = viewModel::offerDone,
            dismissShowing = snackbar::dismissShownUndo,
        )
    }
    OutboxContent(
        entries = entries,
        sendingNow = sendingNow,
        onRetry = viewModel::retry,
        onSendNow = viewModel::sendNow,
        onEdit = { viewModel.edit(it, onEdit) },
        onDelete = viewModel::delete,
        onBack = onBack,
        snackbar = snackbar,
        onUndoTapped = { (it as? OutboxUndoOffer)?.let(viewModel::undoOnce) },
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun OutboxContent(
    entries: List<OutboxEntry>,
    onRetry: (Long) -> Unit,
    onSendNow: (Long) -> Unit,
    onEdit: (Long) -> Unit,
    onDelete: (Long) -> Unit,
    onBack: () -> Unit,
    snackbar: SnackbarHostState = remember { SnackbarHostState() },
    onUndoTapped: (Any) -> Unit = {},
    sendingNow: Boolean = false,
) {
    val now = nowSeconds(ticking = sendingNow, entries = entries)
    Scaffold(
        snackbarHost = { UndoSnackbarHost(snackbar, onUndoTapped) },
        topBar = {
            MailcraneTopBar(
                title = { Text(stringResource(R.string.outbox_title)) },
                navigationIcon = {
                    IconButton(onClick = onBack) {
                        Icon(
                            painter = painterResource(R.drawable.ic_mc_back),
                            contentDescription = stringResource(R.string.settings_back),
                        )
                    }
                },
            )
        },
    ) { padding ->
        if (entries.isEmpty()) {
            Box(Modifier.fillMaxSize().padding(padding), contentAlignment = Alignment.Center) {
                Text(stringResource(R.string.outbox_empty))
            }
        } else {
            LazyColumn(Modifier.fillMaxSize().padding(padding), flingBehavior = tapThroughFling()) {
                items(items = entries, key = { it.id }) { entry ->
                    val beingSent = isBeingSent(entry, sendingNow, now)
                    OutboxRow(entry, beingSent, onRetry, onSendNow, onEdit, onDelete)
                    HorizontalDivider()
                }
            }
        }
    }
}

@Composable
private fun OutboxRow(
    entry: OutboxEntry,
    beingSent: Boolean,
    onRetry: (Long) -> Unit,
    onSendNow: (Long) -> Unit,
    onEdit: (Long) -> Unit,
    onDelete: (Long) -> Unit,
) {
    Column(Modifier.padding(horizontal = 16.dp, vertical = 12.dp)) {
        Text(
            text = entry.subject.ifBlank { stringResource(R.string.local_drafts_no_subject) },
            style = MaterialTheme.typography.titleMedium,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        Text(entry.to, maxLines = 1, overflow = TextOverflow.Ellipsis)
        entry.sendAt?.let { at ->
            Text(
                text = stringResource(R.string.outbox_scheduled_for, formatSendAt(at)),
                style = MaterialTheme.typography.bodySmall,
            )
        }
        val status = stringResource(if (beingSent) R.string.outbox_sending else outboxStatus(entry))
        Text(
            text = status,
            color =
                if (entry.state == OutboxEntryState.FAILED) {
                    MaterialTheme.colorScheme.error
                } else {
                    MaterialTheme.colorScheme.onSurfaceVariant
                },
            style = MaterialTheme.typography.bodySmall,
            // While the bar below says it, so TalkBack reads "Sending…" once.
            modifier = if (beingSent) Modifier.clearAndSetSemantics {} else Modifier,
        )
        if (beingSent) {
            LinearProgressIndicator(
                Modifier
                    .fillMaxWidth()
                    .padding(vertical = 4.dp)
                    .testTag("outbox-sending-${entry.id}")
                    .semantics { contentDescription = status },
            )
        }
        // A due row the running attempt is about to take is as good as sending: no Edit or Delete under it (#1314).
        if (!beingSent && entry.state != OutboxEntryState.SENDING && entry.state != OutboxEntryState.HELD_BY_SERVER) {
            Row {
                if (entry.state == OutboxEntryState.FAILED || entry.state == OutboxEntryState.NOT_SAVED) {
                    TextButton(onClick = { onRetry(entry.id) }) { Text(stringResource(R.string.outbox_retry)) }
                }
                if (entry.canSendNow) {
                    TextButton(onClick = { onSendNow(entry.id) }) { Text(stringResource(R.string.outbox_send_now)) }
                }
                // A sent message can't be edited; it's only its copy that's missing.
                if (entry.state != OutboxEntryState.NOT_SAVED) {
                    TextButton(onClick = { onEdit(entry.id) }) { Text(stringResource(R.string.outbox_edit)) }
                }
                TextButton(onClick = { onDelete(entry.id) }) { Text(stringResource(R.string.outbox_delete)) }
            }
        }
    }
}

/**
 * "Sending N messages…" with a progress bar, at the top of the mailbox while a sender uploads [count] of the account's
 * messages (#1314); a tap opens the Outbox with [onOpen]. A live region, so TalkBack says it once when it appears.
 */
@Composable
fun SendingStrip(
    count: Int,
    onOpen: () -> Unit,
) {
    Surface(
        color = MaterialTheme.colorScheme.secondaryContainer,
        contentColor = MaterialTheme.colorScheme.onSecondaryContainer,
        modifier =
            Modifier
                .fillMaxWidth()
                .heightIn(min = 48.dp)
                .testTag("outbox-sending-strip")
                .clickable(role = Role.Button, onClick = onOpen)
                .semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite },
    ) {
        Column {
            Text(
                text = pluralStringResource(R.plurals.outbox_sending_strip, count, count),
                style = MaterialTheme.typography.bodyMedium,
                modifier = Modifier.padding(horizontal = 16.dp, vertical = 12.dp),
            )
            LinearProgressIndicator(Modifier.fillMaxWidth())
        }
    }
}

/**
 * The wall clock in Unix seconds for [isBeingSent]. While [ticking], it is read again each time one of [entries]
 * falls due, so a row that falls due during a send attempt is shown as being sent without waiting for the next
 * re-read (#1314 review). It waits only for rows that will fall due, so it never ticks without end.
 */
@Composable
fun nowSeconds(
    ticking: Boolean,
    entries: List<OutboxEntry>,
): Long {
    val now = remember { mutableLongStateOf(System.currentTimeMillis() / 1000) }
    LaunchedEffect(ticking, entries) {
        now.longValue = System.currentTimeMillis() / 1000
        while (ticking) {
            val next =
                entries
                    .filter { it.state == OutboxEntryState.QUEUED && it.nextAttemptAt > now.longValue }
                    .minOfOrNull { it.nextAttemptAt } ?: break
            delay((next - now.longValue) * 1000)
            now.longValue = System.currentTimeMillis() / 1000
        }
    }
    return now.longValue
}

/**
 * Whether [entry] goes out in the send attempt running now (#1314), with [sendingNow] true while one runs for its
 * account: the one being sent, or a queued one that is due, since an attempt sends every due message and the core
 * only marks each "sending" as it gets to it. A row left "sending" while no attempt runs (the app stopped mid-send)
 * isn't, until the next attempt checks it; nor is one waiting out Undo send, a later retry or its scheduled time.
 * [nowSeconds] is Unix time, like [OutboxEntry.nextAttemptAt].
 */
internal fun isBeingSent(
    entry: OutboxEntry,
    sendingNow: Boolean,
    nowSeconds: Long,
): Boolean =
    sendingNow &&
        (
            entry.state == OutboxEntryState.SENDING ||
                entry.state == OutboxEntryState.QUEUED &&
                entry.nextAttemptAt <= nowSeconds
        )

/** How many of [entries] the send attempt running now sends (#1314): see [isBeingSent]. */
internal fun sendingCount(
    entries: List<OutboxEntry>,
    sendingNow: Boolean,
    nowSeconds: Long,
): Int = entries.count { isBeingSent(it, sendingNow, nowSeconds) }

/** Why the message is still here, in words. */
internal fun outboxStatus(entry: OutboxEntry): Int =
    when (entry.state) {
        OutboxEntryState.SENDING -> R.string.outbox_sending
        OutboxEntryState.NOT_SAVED -> R.string.outbox_not_saved
        OutboxEntryState.HELD_BY_SERVER -> R.string.outbox_held_by_server
        OutboxEntryState.QUEUED ->
            when {
                entry.scheduledBy == ScheduledBy.DEVICE -> R.string.outbox_scheduled_device
                entry.scheduledBy == ScheduledBy.UNDECIDED -> R.string.outbox_scheduled_undecided
                entry.attempts == 0u -> R.string.outbox_waiting
                else -> R.string.outbox_will_retry
            }
        OutboxEntryState.FAILED ->
            when (entry.lastError) {
                "auth", "missing_credentials" -> R.string.outbox_failed_auth
                "sign_in_again" -> R.string.outbox_failed_sign_in_again
                "app_password_required" -> R.string.outbox_failed_app_password
                "recipients_rejected" -> R.string.outbox_failed_recipients
                "too_large" -> R.string.outbox_failed_too_large
                else -> R.string.outbox_failed
            }
    }
