package app.mailcrane.ui.folders

import androidx.lifecycle.ViewModel
import app.mailcrane.settings.AfterMoveAction
import app.mailcrane.settings.AppSettings
import app.mailcrane.ui.compose.DraftRequest
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.flow.first
import javax.inject.Inject

/**
 * The messages next to an open message in the list it was opened from, taken when it opened (M4-15). By id,
 * not position, so mail arriving or leaving above it later doesn't shift them (#372 review).
 */
data class Neighbours(
    val previous: Long?,
    val next: Long?,
)

/**
 * The list an open message was opened from, taken when it opened (#514): the folder (or the Unified Inbox),
 * the conversation if it was opened from one, and the order shown then.
 */
data class Origin(
    val folderId: Long,
    val threadId: Long?,
    val order: List<Long>,
)

/**
 * Where a message was opened from (#580), recorded with each opening: the folder list (a tap, or J/K, which
 * step through it), a conversation, or search, which isn't a list to step through.
 */
enum class OpenedFrom { LIST, THREAD, SEARCH }

/**
 * The open message's [Origin], or null when it has none: nothing open, or opened from search. Its list is the
 * one it was opened from: [threadOrder] for a conversation, [listOrder] otherwise, even with a conversation
 * still open beside it (J/K, #580).
 */
fun originOf(
    messageId: Long?,
    from: OpenedFrom,
    folderId: Long?,
    threadId: Long?,
    listOrder: List<Long>,
    threadOrder: List<Long>,
): Origin? =
    when {
        messageId == null || folderId == null || from == OpenedFrom.SEARCH -> null
        from == OpenedFrom.THREAD && threadId != null -> Origin(folderId, threadId, threadOrder)
        else -> Origin(folderId, null, listOrder)
    }

/** [id]'s neighbours in [order], or null if it isn't there (opened from search, or from elsewhere). */
fun neighboursIn(
    order: List<Long>,
    id: Long?,
): Neighbours? {
    val i = if (id == null) -1 else order.indexOf(id)
    if (i < 0) return null
    return Neighbours(previous = order.getOrNull(i - 1), next = order.getOrNull(i + 1))
}

/**
 * The message J/K opens, [delta] steps along [order] from the open one (#1025): from the message shown (the
 * copy, after a followed move) or the one opened, whichever [order] holds. When it holds neither (the message
 * moved away, or its stale row went on a refresh), from the [neighbours] taken when it opened; with none of
 * those (opened from search, or nothing open), the first in [order], unless [firstWhenLost] is false: then
 * nothing (a conversation, #1317).
 */
fun messageAtStep(
    order: List<Long>,
    shown: Long?,
    opened: Long?,
    delta: Int,
    neighbours: Neighbours?,
    firstWhenLost: Boolean = true,
): Long? {
    // After a followed move, the opened id is a stale row: step past it, or K from the copy would land on it,
    // already open, and do nothing (#1058 review).
    val steps = if (shown != null && shown != opened && shown in order) order - setOfNotNull(opened) else order
    val i = listOfNotNull(shown, opened).firstNotNullOfOrNull { id -> steps.indexOf(id).takeIf { it >= 0 } }
    val remembered = if (delta > 0) neighbours?.next else neighbours?.previous
    return when {
        i != null -> steps.getOrNull(i + delta)
        // A remembered neighbour only while the list still holds it: one that left meanwhile (deleted, in Trash)
        // must never open (#566, #1058 review).
        opened != null && remembered != null && remembered in order -> remembered
        // Opened from search, or nothing open, or the neighbour is gone: the first, as before.
        firstWhenLost -> order.firstOrNull()
        else -> null
    }
}

/** A message J/K opens, and where it counts as opened from (#1317). */
data class Step(
    val messageId: Long,
    val from: OpenedFrom,
)

/**
 * Where J/K goes, [delta] steps from the open message (#1317). While the search results are shown, nowhere,
 * whatever the message was opened from (#2307): the list J/K would step through isn't on screen, so they could
 * open a message the results don't show and can't mark, and in one pane Back would return to results without it.
 * Otherwise: opened from a conversation that is still open, through [threadOrder] (the order the conversation
 * shows, as last reported), staying in it: at either end, or with the message and its remembered [neighbours]
 * gone from it, nothing opens, never a folder row. Opened
 * from the folder list, or from a conversation closed since (side by side, the message stays open after its
 * conversation closes), through [listOrder] as before; the [neighbours] stand in there only when they are
 * from that folder's list. Opened from search and with search closed since, J/K step through [listOrder] only
 * from a hit that list shows, and otherwise do nothing (they used to open the folder's first message).
 */
fun stepTarget(
    position: StepPosition,
    origin: Origin?,
    neighbours: Neighbours?,
    listOrder: List<Long>,
    threadOrder: List<Long>,
    delta: Int,
): Step? {
    if (position.searchShown) return null
    val (shown, opened, from, openThreadId) = position
    // From the live state, not only the remembered origin, which is null while no folder is selected: a message
    // opened from a conversation never steps to a folder row while that conversation is open.
    val sameThread = origin?.threadId.let { it == null || it == openThreadId }
    val inOpenThread = opened != null && from == OpenedFrom.THREAD && openThreadId != null && sameThread
    if (inOpenThread) {
        val threadNeighbours = neighbours.takeIf { origin?.threadId == openThreadId }
        return messageAtStep(threadOrder, shown, opened, delta, threadNeighbours, firstWhenLost = false)
            ?.let { Step(it, OpenedFrom.THREAD) }
    }
    if (opened != null && from == OpenedFrom.SEARCH) {
        return messageAtStep(listOrder, shown, opened, delta, null, firstWhenLost = false)
            ?.let { Step(it, OpenedFrom.LIST) }
    }
    val listNeighbours = neighbours.takeIf { origin?.threadId == null && origin?.folderId == position.folderId }
    return messageAtStep(listOrder, shown, opened, delta, listNeighbours)?.let { Step(it, OpenedFrom.LIST) }
}

/**
 * Opens J/K's [step] in a conversation once [lookup], the lookup a tap goes through, has said what it is (#1317
 * review): the user's draft there opens in compose ([edit]), as a tap on it does, never only read-only. Either way
 * it becomes the open message ([show]), so the next J goes on past it rather than onto the draft again, and Back
 * from compose returns to it. Nothing opens when [stillApplies] is false once the lookup ends (the user went
 * elsewhere, [tapStillApplies]). A folder-list step needs none of this: it opens to read at once, as before (#1043).
 */
suspend fun openThreadStep(
    step: Step,
    lookup: suspend (Long, OpenedFrom) -> MessageOpening,
    stillApplies: () -> Boolean,
    show: (Step) -> Unit,
    edit: (DraftRequest) -> Unit,
) {
    val opening = lookup(step.messageId, step.from)
    if (!stillApplies()) return
    show(step)
    if (opening is MessageOpening.Edit) edit(opening.request)
}

/**
 * The screen as J/K finds it (#1317): the message shown (the copy, after a followed move), the one opened and
 * where from, the conversation open now, the folder shown, and whether the search results are (#2307: beside
 * the message, or under it in one pane, where Back returns to them).
 */
data class StepPosition(
    val shown: Long?,
    val opened: Long?,
    val from: OpenedFrom,
    val openThreadId: Long?,
    val folderId: Long?,
    val searchShown: Boolean = false,
)

/**
 * [order] without the message that left (#1025): the one acted on (the copy, after a followed move) and the one
 * opened, a stale row by then. J/K must never reach the copy, now in Trash, where a second Delete would delete
 * it for good (#566).
 */
fun withoutLeft(
    order: List<Long>,
    opened: Long?,
    acted: Long,
): List<Long> = order - setOfNotNull(opened, acted)

/**
 * The message to show after the open one was archived, deleted or moved (M4-15), or null for the list.
 * [neighbours] are the open message's, from when it opened; [current] holds those of them still in that list
 * now, read from the store (#514, #580). A neighbour the list no longer holds is gone too, so the list shows.
 */
fun messageAfterLeaving(
    neighbours: Neighbours?,
    action: AfterMoveAction,
    current: List<Long>,
): Long? {
    val target =
        when (action) {
            AfterMoveAction.LIST -> return null
            AfterMoveAction.NEXT -> neighbours?.next
            AfterMoveAction.PREVIOUS -> neighbours?.previous
        }
    return target?.takeIf { it in current }
}

/** "After deleting or moving" for the mailbox screen. */
@HiltViewModel
class AfterMoveViewModel
    @Inject
    constructor(
        private val settings: AppSettings,
    ) : ViewModel() {
        /**
         * The stored choice, read when a message has left: waits for the setting rather than taking the default,
         * so a move right after a cold start follows the user's choice (#654).
         */
        suspend fun action(): AfterMoveAction = settings.afterMoveAction.first()
    }
