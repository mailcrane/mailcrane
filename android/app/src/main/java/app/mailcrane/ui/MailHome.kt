package app.mailcrane.ui

import android.os.SystemClock
import androidx.annotation.StringRes
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.BoundsTransform
import androidx.compose.animation.ExperimentalSharedTransitionApi
import androidx.compose.animation.SharedTransitionLayout
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.SnackbarHostState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import app.mailcrane.R
import app.mailcrane.core.InviteUndoOutcome
import app.mailcrane.ui.components.UndoSnackbarHost
import app.mailcrane.ui.components.dismissShownUndo
import app.mailcrane.ui.components.followUndoOffers
import app.mailcrane.ui.components.showUndo
import app.mailcrane.ui.components.undoTimeLeft
import app.mailcrane.ui.compose.ComposePrefill
import app.mailcrane.ui.compose.ComposeResult
import app.mailcrane.ui.compose.ComposeScreen
import app.mailcrane.ui.compose.DraftRequest
import app.mailcrane.ui.compose.LeftSendsViewModel
import app.mailcrane.ui.compose.ReplyAllConfirmViewModel
import app.mailcrane.ui.compose.ReplyAllDialog
import app.mailcrane.ui.compose.ReplyRequest
import app.mailcrane.ui.compose.UndoResult
import app.mailcrane.ui.compose.UndoSendViewModel
import app.mailcrane.ui.compose.formatSendAt
import app.mailcrane.ui.compose.nextLeftOutcome
import app.mailcrane.ui.compose.shareNotes
import app.mailcrane.ui.compose.shareToOpen
import app.mailcrane.ui.folders.MailboxScreen
import app.mailcrane.ui.message.InviteOutcome
import app.mailcrane.ui.message.InviteRepliesViewModel
import app.mailcrane.ui.message.UnsubscribeResultsViewModel
import app.mailcrane.ui.message.inviteRefusalText
import app.mailcrane.ui.text.ltrIsolate
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import java.io.Serializable
import kotlin.random.Random

/**
 * The signed-in part of the app: the mailbox, and the compose screen, which grows out of the compose
 * button with the theme's expressive spring (standard motion when the system asks for less motion).
 */
@OptIn(ExperimentalSharedTransitionApi::class, ExperimentalMaterial3ExpressiveApi::class)
@Composable
fun MailHome(
    accountId: Long,
    accounts: List<app.mailcrane.core.AccountSummary> = emptyList(),
    onSwitchAccount: (Long) -> Unit = {},
    /** Opens folder [Long] of account [Long] (#1856), for "Go to" on a message of another account. */
    onOpenAccountFolder: (Long, Long) -> Unit = { _, _ -> },
    onAddAccount: () -> Unit = {},
    onRemoveAccount: (Long) -> Unit = {},
    onAccountsChanged: () -> Unit = {},
    openMessageId: Long? = null,
    onMessageOpened: () -> Unit = {},
    /** Open the Unified Inbox first (M4-16). */
    startInUnified: Boolean = false,
    startFolderId: Long? = null,
    onStartShown: () -> Unit = {},
    /** The folder shown changed, for "Open the app on: Last used" (M4-16). */
    onFolderShown: (Long) -> Unit = {},
    /** A share or mail link from another app to open Compose with (#1341); [onShareOpened] once it is. */
    shareRequest: ComposePrefill? = null,
    onShareOpened: () -> Unit = {},
) {
    var composing by rememberSaveable { mutableStateOf(false) }
    var reply by rememberSaveable { mutableStateOf<ReplyRequest?>(null) }
    var draft by rememberSaveable { mutableStateOf<DraftRequest?>(null) }
    var prefill by rememberSaveable { mutableStateOf<ComposePrefill?>(null) }
    // A new one for each opening of Compose (#1981): the closing screen, its arguments cleared as it fades out,
    // can't start the next message, and a Compose opened during that fade starts afresh.
    // Counted on from a random start: never the last id again, nor, likely, one a longer-lived Compose closed.
    var composeSession by rememberSaveable { mutableLongStateOf(Random.nextLong()) }

    // Sets what Compose opens with, under a new session. False, changing nothing, while Compose is already open
    // (#1983 review): a tap on the mailbox as Compose fades in would otherwise swap the message under the first one,
    // keeping its From and signature.
    fun openCompose(
        newReply: ReplyRequest? = null,
        newDraft: DraftRequest? = null,
        newPrefill: ComposePrefill? = null,
    ): Boolean {
        if (composing) return false
        reply = newReply
        draft = newDraft
        prefill = newPrefill
        composeSession++
        composing = true
        return true
    }
    var notice by rememberSaveable { mutableStateOf<String?>(null) }
    val resources = LocalResources.current
    // A sent message still waiting while Undo is offered. It keeps when it was sent, not only how long it
    // waits: after a rotation the snackbar shows for what is left, never the full wait again (#656).
    val undoable = rememberSaveable { mutableStateOf<PendingSend?>(null) }
    val undoSnackbar = remember { SnackbarHostState() }
    // What became of each Undo tapped, in order, said on the Undo's own snackbar so it shows over Compose too
    // (#1130 review). Saved, so a rotation doesn't lose one.
    val undoNotes = rememberSaveable { mutableStateOf<List<String>>(emptyList()) }
    val undoer: UndoSendViewModel = hiltViewModel()
    val replyAll: ReplyAllConfirmViewModel = hiltViewModel()
    val replyToOpen by replyAll.open.collectAsStateWithLifecycle()
    LaunchedEffect(replyToOpen) {
        replyToOpen?.let {
            openCompose(newReply = it)
            replyAll.opened()
        }
    }
    replyAll.asking.collectAsStateWithLifecycle().value?.let { ask ->
        ReplyAllDialog(
            count = ask.count,
            onReplyAll = replyAll::replyAll,
            onSenderOnly = replyAll::senderOnly,
            onDismiss = replyAll::cancel,
        )
    }
    UndoSendOffers(
        offer = undoable,
        snackbar = undoSnackbar,
        notes = undoNotes,
        message = resources.getString(R.string.undo_send_sending),
        actionLabel = resources.getString(R.string.undo_send_undo),
        onUndo = { undoer.undo(it.outboxId, accountId, it.inviteMessageId) },
    )
    // Applied to this composition's state, even for an Undo tapped before a rotation (#1135).
    UndoSendResults(
        undoer = undoer,
        accountId = accountId,
        onDraft = {
            if (composing) {
                // A second Undo while Compose has the first back open (#1113 review): swapping
                // the draft would drop what the user is typing, so this one stays in Drafts.
                undoNotes.value += resources.getString(R.string.undo_send_kept_in_drafts)
            } else {
                openCompose(newDraft = DraftRequest(draftId = it))
            }
        },
        onTooLate = { undoNotes.value += resources.getString(R.string.undo_send_too_late) },
        onFailed = { undoNotes.value += resources.getString(R.string.undo_send_failed) },
        onInvite = { outcome ->
            when (outcome) {
                // The card's buttons come back by themselves.
                InviteUndoOutcome.UNDONE -> {}
                InviteUndoOutcome.TOO_LATE -> undoNotes.value += resources.getString(R.string.invite_undo_too_late)
                InviteUndoOutcome.FAILED -> undoNotes.value += resources.getString(R.string.invite_undo_failed)
            }
        },
    )
    // A share or mail link opens Compose (#1341), from the account shown. One that comes while Compose is open waits
    // until it closes: it never replaces what the user is typing.
    val opened by rememberUpdatedState(onShareOpened)
    LaunchedEffect(shareRequest, composing) {
        val share = shareToOpen(shareRequest, composing) ?: return@LaunchedEffect
        openCompose(newPrefill = share)
        // Said on the snackbar that shows over Compose, like Undo's notes.
        undoNotes.value += shareNotes(share, resources)
        opened()
    }
    // What a send gave, said the same way from compose and from an unsubscribe email (#1057).
    val showResult: (ComposeResult) -> Unit = { result ->
        if (result is ComposeResult.Sent) {
            notice =
                if (result.rejected.isEmpty()) {
                    resources.getString(R.string.compose_sent)
                } else {
                    resources.getString(
                        R.string.compose_sent_partly,
                        result.rejected.joinToString(", ") { ltrIsolate(it) },
                    )
                }
        }
        if (result is ComposeResult.Undoable) {
            undoable.value = PendingSend(result.outboxId, result.seconds, result.sentAt)
        }
        if (result is ComposeResult.Scheduled) {
            notice = resources.getString(R.string.schedule_done, formatSendAt(result.sendAt))
        }
        queuedNotice(result)?.let { notice = resources.getString(it) }
        if (result is ComposeResult.SavedDraft) {
            notice = resources.getString(R.string.compose_draft_saved)
        }
        if (result is ComposeResult.LeftWithoutFiles) {
            // A second Back while files were still read (#2041): said here, as the screen that could is gone.
            val text =
                if (result.draftSaved) {
                    R.string.compose_left_without_files_saved
                } else {
                    R.string.compose_left_without_files
                }
            notice = resources.getString(text)
        }
    }
    // An unsubscribe email sent from a message's dialog (#1057): its outcome is said here, which outlives the
    // message screen and a rotation (#1089 review).
    val unsubscribes: UnsubscribeResultsViewModel = hiltViewModel()
    val unsubscribed by unsubscribes.results.latest.collectAsStateWithLifecycle()
    LaunchedEffect(unsubscribed) {
        val outcome = unsubscribed ?: return@LaunchedEffect
        val result = outcome.result
        if (result != null) {
            showResult(result)
        } else {
            // With a web page, the next tap opens it instead (#3162).
            val text = if (outcome.webPage) R.string.unsubscribe_send_failed_web else R.string.unsubscribe_send_failed
            notice = resources.getString(text)
        }
        unsubscribes.results.shown(outcome)
    }
    // The outcome of a message whose Compose screen left without closing it (#1997): an account switch or the app
    // lock ended it, so its Undo or its rejected recipients are said here, one at a time and once each.
    val leftSends: LeftSendsViewModel = hiltViewModel()
    val leftPending by leftSends.results.pending.collectAsStateWithLifecycle()
    val undoOffered = undoable.value != null
    LaunchedEffect(leftPending, notice, undoOffered, composing) {
        // Its Undo window may have closed while it waited behind another: then it is only said as sent (#1997).
        val saying =
            nextLeftOutcome(leftPending, notice != null, undoOffered, composing, SystemClock.elapsedRealtime())
                ?: return@LaunchedEffect
        showResult(saying.result)
        leftSends.results.shown(saying.outcome)
    }
    // A calendar invite's answer (#263): offered for Undo with the sends' own snackbar, which outlives the message
    // screen, so leaving the message or moving to the next one keeps the Undo, and a tap is never lost (#1135).
    val inviteReplies: InviteRepliesViewModel = hiltViewModel()
    val inviteOutcome by inviteReplies.replies.latest.collectAsStateWithLifecycle()
    LaunchedEffect(inviteOutcome) {
        val outcome = inviteOutcome ?: return@LaunchedEffect
        when (outcome) {
            is InviteOutcome.Undoable ->
                undoable.value =
                    PendingSend(
                        outcome.outboxId,
                        outcome.seconds,
                        outcome.sentAt,
                        text = outcome.text,
                        inviteMessageId = outcome.messageId,
                    )
            is InviteOutcome.Refused -> notice = resources.getString(inviteRefusalText(outcome.reason))
        }
        inviteReplies.replies.shown(outcome)
    }
    Box(Modifier.fillMaxSize()) {
        ComposeOrMailbox(
            composing = composing,
            compose = { shared ->
                ComposeScreen(
                    accountId = accountId,
                    reply = reply,
                    draft = draft,
                    prefill = prefill,
                    session = composeSession,
                    onDone = { result ->
                        showResult(result)
                        composing = false
                        reply = null
                        draft = null
                        prefill = null
                    },
                    modifier = shared,
                )
            },
            mailbox = { shared ->
                MailboxScreen(
                    accountId = accountId,
                    accounts = accounts,
                    onSwitchAccount = onSwitchAccount,
                    onOpenAccountFolder = onOpenAccountFolder,
                    onAddAccount = onAddAccount,
                    onRemoveAccount = onRemoveAccount,
                    onAccountsChanged = onAccountsChanged,
                    openMessageId = openMessageId,
                    onMessageOpened = onMessageOpened,
                    startInUnified = startInUnified,
                    startFolderId = startFolderId,
                    onStartShown = onStartShown,
                    onFolderShown = onFolderShown,
                    onCompose = {
                        openCompose()
                    },
                    // A Reply all to many people asks first (#3020); every other reply opens at once.
                    onReply = replyAll::request,
                    onOpenDraft = {
                        openCompose(newDraft = it)
                    },
                    onComposeTo = {
                        // A mail link in a message, cut to the limit (#1341 review), says so as a share does.
                        if (openCompose(newPrefill = it)) undoNotes.value += shareNotes(it, resources)
                    },
                    composeFabModifier = shared,
                    notice = notice,
                    onNoticeShown = { notice = null },
                )
            },
        )
        // Just above the keyboard while composing (the app is edge to edge), above the mailbox's button otherwise.
        // navigationBarsPadding first: imePadding then pads only what the keyboard adds beyond the bar (#1982).
        UndoSendSnackbarHost(
            snackbar = undoSnackbar,
            offer = undoable,
            onUndo = { undoer.undo(it.outboxId, accountId, it.inviteMessageId) },
            modifier =
                Modifier
                    .align(Alignment.BottomCenter)
                    .navigationBarsPadding()
                    .imePadding()
                    .padding(bottom = if (composing) 8.dp else 88.dp),
        )
    }
}

/**
 * Compose or the mailbox, with the shared container transform between them ([compose] and [mailbox]
 * get the shared-bounds modifier). The mailbox's saved state (each folder's scroll position, an open
 * search or thread) is kept while Compose replaces it, so closing Compose returns to where the user was
 * (#496). Compose's isn't kept: each new message starts empty.
 */
@Composable
internal fun ComposeOrMailbox(
    composing: Boolean,
    compose: @Composable (Modifier) -> Unit,
    mailbox: @Composable (Modifier) -> Unit,
) {
    val motion = MaterialTheme.motionScheme
    val spatial = motion.defaultSpatialSpec<Rect>()
    val bounds = BoundsTransform { _, _ -> spatial }
    val screens = rememberSaveableStateHolder()
    SharedTransitionLayout {
        AnimatedContent(
            targetState = composing,
            transitionSpec = {
                fadeIn(motion.defaultEffectsSpec()) togetherWith fadeOut(motion.fastEffectsSpec())
            },
            label = "compose",
        ) { open ->
            val shared =
                Modifier.sharedBounds(
                    sharedContentState = rememberSharedContentState(key = "compose"),
                    animatedVisibilityScope = this@AnimatedContent,
                    boundsTransform = bounds,
                )
            if (open) {
                compose(shared)
            } else {
                screens.SaveableStateProvider("mailbox") { mailbox(shared) }
            }
        }
    }
}

/**
 * Undo send for the send [offer] holds, offered for as long as the message waits; after that it's on its way. Like the
 * list's Undo (#656), the newest send replaces an offer still on screen, whose message then just goes, and an
 * Undo tapped in the same frame as a newer send still undoes its own message (#1113: a send's result, such as an
 * unsubscribe email's, arriving while another's Undo shows). [offer] is cleared once the send it still holds has
 * been handled; one already replaced by a newer send leaves that newer one alone. It is read live, not from the
 * last composition, so a tapped Undo finishing before the newer send recomposes can't clear the newer one.
 *
 * [notes], what became of each Undo (#1130 review), show one at a time, oldest first, and only while no offer is
 * pending, so they don't hold up an Undo: a new offer puts the one on screen away (a frame later), and it comes back
 * once that offer has gone. Each is removed once shown; one cut short by a rotation shows again.
 */
@Composable
internal fun UndoSendOffers(
    offer: MutableState<PendingSend?>,
    snackbar: SnackbarHostState,
    notes: MutableState<List<String>>,
    message: String,
    actionLabel: String,
    onUndo: (PendingSend) -> Unit,
    now: () -> Long = SystemClock::elapsedRealtime,
) {
    // A new holder doesn't restart the effect (that would cancel the offer being handled): it is followed instead.
    val holder by rememberUpdatedState(offer)
    val texts by rememberUpdatedState(message to actionLabel)
    val undo by rememberUpdatedState(onUndo)
    val clock by rememberUpdatedState(now)
    LaunchedEffect(snackbar) {
        followUndoOffers(
            offers = snapshotFlow { holder.value },
            timeLeft = { it.timeLeft(clock()) },
            // An invite answer says which (#263), a message just "Sending…".
            show = {
                pending,
                timeLeft,
                ->
                snackbar.showUndo(pending.text ?: texts.first, texts.second, timeLeft, pending)
            },
            // Nothing when the tap's click already undid it (UndoSendSnackbarHost, #1135).
            onUndo = { undo(it) },
            // Only that very offer: a newer send that replaced it keeps its own.
            onDone = { if (holder.value == it) holder.value = null },
            dismissShowing = snackbar::dismissShownUndo,
        )
    }
    val notesHolder by rememberUpdatedState(notes)
    val offerPending = offer.value != null
    LaunchedEffect(offerPending) {
        if (offerPending) return@LaunchedEffect
        // Each in turn, the same text twice included; one added meanwhile doesn't restart the one on screen.
        while (true) {
            val next = snapshotFlow { notesHolder.value.firstOrNull() }.filterNotNull().first()
            snackbar.showSnackbar(next)
            notesHolder.value = notesHolder.value.drop(1)
        }
    }
}

/**
 * The Undo send snackbar's host: an Undo tapped starts [onUndo] at the click, so a rotation in the same frame can't
 * lose it, and clears [offer] if it still holds that send, so the new screen doesn't offer it again (#1135).
 */
@Composable
internal fun UndoSendSnackbarHost(
    snackbar: SnackbarHostState,
    offer: MutableState<PendingSend?>,
    onUndo: (PendingSend) -> Unit,
    modifier: Modifier = Modifier,
) {
    val holder by rememberUpdatedState(offer)
    val undo by rememberUpdatedState(onUndo)
    UndoSnackbarHost(
        state = snackbar,
        onTapped = { tapped ->
            if (tapped is PendingSend) {
                undo(tapped)
                if (holder.value == tapped) holder.value = null
            }
        },
        modifier = modifier,
    )
}

/**
 * What became of each Undo send, applied by whichever composition is on screen when it comes: one started before a
 * rotation reaches the new screen's state, not the gone one's (#1135). Only [accountId]'s: another account's result
 * (the user switched accounts before it came) is dropped, as before #1135, and its draft stays in that account's
 * Drafts (#1147 review). A process death between the tap and the result isn't covered: the core either reopened
 * the draft (it's in Drafts) or the message went.
 */
@Composable
internal fun UndoSendResults(
    undoer: UndoSendViewModel,
    accountId: Long,
    onDraft: (Long) -> Unit,
    onTooLate: () -> Unit,
    onFailed: () -> Unit,
    onInvite: (InviteUndoOutcome) -> Unit = {},
) {
    val invite by rememberUpdatedState(onInvite)
    val draft by rememberUpdatedState(onDraft)
    val tooLate by rememberUpdatedState(onTooLate)
    val failed by rememberUpdatedState(onFailed)
    LaunchedEffect(undoer, accountId) {
        undoer.results.collect { pending ->
            // Applied and marked in one go, with no suspension between: a rotation can't drop one half done.
            val next = pending.firstOrNull() ?: return@collect
            if (next.accountId == accountId) {
                when (next) {
                    is UndoResult.Draft -> draft(next.draftId)
                    is UndoResult.TooLate -> tooLate()
                    is UndoResult.Failed -> failed()
                    is UndoResult.Invite -> invite(next.outcome)
                }
            }
            undoer.resultShown()
        }
    }
}

/**
 * A sent message waiting [seconds] in the outbox while Undo is offered, sent at [sentAt] on
 * `SystemClock.elapsedRealtime()`, which keeps counting through a rotation or the app's process ending.
 */
internal data class PendingSend(
    val outboxId: Long,
    val seconds: Int,
    val sentAt: Long,
    /** What the Undo snackbar says instead of "Sending…": a calendar invite's answer names itself (#263). */
    val text: String? = null,
    /** For a calendar invite's answer, the invite's message: Undo takes the answer back, no draft (#263). */
    val inviteMessageId: Long? = null,
) : Serializable {
    /** What is left at [now] of the wait; 0 once the message is on its way (#656). */
    fun timeLeft(now: Long): Long = undoTimeLeft(sentAt, now, seconds * 1_000L)
}

/** The notice for a queued [result] (#2928): a locked secret store says so, not "back online"; null otherwise. */
@StringRes
internal fun queuedNotice(result: ComposeResult): Int? =
    when (result) {
        ComposeResult.Queued -> R.string.compose_queued
        ComposeResult.QueuedLocked -> R.string.compose_queued_locked
        else -> null
    }
