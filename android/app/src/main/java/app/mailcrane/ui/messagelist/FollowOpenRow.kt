package app.mailcrane.ui.messagelist

import android.provider.Settings
import androidx.compose.foundation.gestures.animateScrollBy
import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.isActive

/**
 * One item the list has laid out: its index, and where it starts and how tall it is, in pixels; [header] for a date
 * header (#2324).
 */
internal data class ListSlot(
    val index: Int,
    val offset: Int,
    val size: Int,
    val header: Boolean = false,
)

/** How the list moves so the open message's row shows whole (#2324). */
internal sealed interface RowFollow {
    /** The row shows already, or isn't one the list can find: the list stays where it is. */
    data object Stay : RowFollow

    /** Scroll by [px] pixels, negative toward the top. For a row not laid out yet, an estimate checked again after. */
    data class By(
        val px: Int,
    ) : RowFollow

    /** Far from the rows on screen: go to it first, then place it. */
    data class JumpTo(
        val index: Int,
    ) : RowFollow
}

/**
 * Whether, and how far, the list scrolls to show the item at [target] whole (#2324). [slots] are the items laid
 * out. A date header at the top edge is pinned there, whatever its index (#2324 review: the first visible item
 * itself, partly scrolled off, is drawn pinned at the top too): the rows under it are hidden, so the room starts
 * below it. Between [start] and [end] is the list's viewport, as its layout info gives it.
 * A row taller than the room counts as shown while its top is and it fills at least half the room, so a tap on a
 * long one doesn't move the list, but one that only peeks in at the bottom is scrolled up.
 * A row not laid out yet is estimated at the rows' usual height, at most [maxStep]: a conversation's expanded
 * messages are thousands of pixels tall, and an estimate from them would scroll far past the row (#2324 review).
 */
internal fun rowFollow(
    slots: List<ListSlot>,
    target: Int,
    start: Int,
    end: Int,
    maxStep: Int = Int.MAX_VALUE,
): RowFollow {
    val pinned = slots.filter { it.header && it.offset <= start }
    val rows = slots - pinned.toSet()
    if (rows.isEmpty()) return RowFollow.Stay
    // Below the pinned header, if one is: it hides what is under it.
    val top = pinned.maxOfOrNull { it.offset + it.size }?.coerceAtLeast(start) ?: start
    val row = rows.firstOrNull { it.index == target }
    if (row != null) {
        val bottom = row.offset + row.size
        val room = end - top
        return when {
            row.size > room ->
                if (row.offset in top until end && end - row.offset >= room / 2) {
                    RowFollow.Stay
                } else {
                    RowFollow.By(row.offset - top)
                }
            row.offset < top -> RowFollow.By(row.offset - top)
            bottom > end -> RowFollow.By(bottom - end)
            else -> RowFollow.Stay
        }
    }
    val first = rows.minBy { it.index }
    val last = rows.maxBy { it.index }
    // A row or two off either edge, as each J or K is, scrolls there by the rows' usual height rather than jumping.
    val step = (rows.sumOf { it.size } / rows.size).coerceAtMost(maxStep).coerceAtLeast(1)
    val px =
        when {
            target > last.index && target - last.index <= rows.size ->
                last.offset + last.size - end + (target - last.index) * step
            target < first.index && first.index - target <= rows.size ->
                first.offset - top - (first.index - target) * step
            target > last.index || target < first.index -> return RowFollow.JumpTo(target)
            else -> return RowFollow.Stay
        }
    return if (px == 0) RowFollow.JumpTo(target) else RowFollow.By(px)
}

/**
 * Whether the list follows [open], the open message's ids, given the ids it last followed (#2324 self-review): only
 * for a message it hasn't followed yet. The same message under another id (the copy the reader shows after a
 * followed move, #1025, which adds its id to the set) isn't a new one; nor is the same set again once the list
 * comes back to the screen or its row comes back to the list, so the list stays where the user scrolled it.
 */
internal fun followsAgain(
    open: Set<Long>,
    followed: LongArray,
): Boolean = open.isNotEmpty() && followed.none { it in open }

/** Passes at most: a row not laid out takes an estimate or a jump, then one to place it, so this is room to spare. */
private const val FOLLOW_PASSES = 4

/** The most a row not laid out yet is taken to be: about an ordinary row, so an estimate never runs far past it. */
private val FOLLOW_STEP_MAX = 96.dp

/**
 * With the reader beside the list, keeps the open message's row on screen as J and K step through the list
 * (#2324): each time the open message changes, the list scrolls so its row at [targetIndex] shows whole, and only
 * if it doesn't already, so a tap on a row on screen leaves the list as it is. [targetIndex] is null when the
 * message isn't in the list (a page not loaded yet, or one opened from elsewhere): then the list stays put.
 * Keyed on the message, not on its index, so rows that arrive or leave don't move the list on their own; but with
 * [followAtStart], a row that turns up once the list has loaded (a rotation to two panes with a message open) is
 * shown once, and only once ([followsAgain]). Without it, the message open when the list is first composed isn't
 * followed: a conversation opens at its own start (#1383, #2324 review), and only a change of the open message
 * moves it.
 * A follow counts as done only once it has settled, or the user's own drag stopped it, so one cut short (its row
 * left the list for a moment during a reload) runs again when the row is back.
 * [start] and [end] in [rowFollow] leave out the list's content padding: the space under the last row that keeps it
 * clear of the compose button (#464) is covered by the button.
 */
@Composable
internal fun FollowOpenRow(
    listState: LazyListState,
    openMessageIds: Set<Long>,
    targetIndex: Int?,
    followAtStart: Boolean = true,
) {
    val context = LocalContext.current
    // Animations off (the animator duration scale is 0): it jumps there.
    val animate =
        remember(context) {
            Settings.Global.getFloat(context.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f) != 0f
        }
    val maxStep = with(LocalDensity.current) { FOLLOW_STEP_MAX.roundToPx() }
    val target by rememberUpdatedState(targetIndex)
    val found = targetIndex != null
    // Saved, so a rotation or the list coming back doesn't take it back to the open row the user scrolled away from.
    var followed by rememberSaveable {
        mutableStateOf(if (followAtStart) LongArray(0) else openMessageIds.toLongArray())
    }
    val width = LocalConfiguration.current.screenWidthDp
    var followedWidth by rememberSaveable { mutableIntStateOf(width) }
    // A new open message restarts this, cancelling a scroll still running: holding J, the latest one wins.
    LaunchedEffect(openMessageIds, found, width) {
        // A conversation in a new width (a rotation, #3234 self-review) keeps its place, as it opens at its own start:
        // a message opened in one pane since the last follow in two isn't a step of J or K.
        if (!followAtStart && followedWidth != width) {
            followedWidth = width
            followed = openMessageIds.toLongArray()
            return@LaunchedEffect
        }
        // A conversation composed before the reader had a message open (#2324 self-review): the first one it shows
        // is where it started, not a step, so it isn't followed either.
        if (!followAtStart && followed.isEmpty() && openMessageIds.isNotEmpty()) {
            followed = openMessageIds.toLongArray()
            return@LaunchedEffect
        }
        if (!found || !followsAgain(openMessageIds, followed)) return@LaunchedEffect
        // Not laid out yet on the first frame: wait until it is.
        snapshotFlow { listState.layoutInfo.visibleItemsInfo.isNotEmpty() }.first { it }
        try {
            followPasses(listState, { target }, animate, maxStep)
        } catch (e: CancellationException) {
            // A drag by the user stops the scroll, not this effect (#2324 self-review): the list stays where they
            // took it, and counts as followed. A newer open message or the row leaving the list cancels the effect
            // itself: then it isn't done, and runs again.
            if (!currentCoroutineContext().isActive) throw e
        }
        followed = openMessageIds.toLongArray()
    }
}

/**
 * Scrolls until the row at [target] shows whole ([rowFollow]), the list can't scroll further, or [FOLLOW_PASSES]
 * passes have run; then, if it still isn't laid out, goes to it (#2324 self-review), so a follow never ends with the
 * row out of sight. Returns early, row not shown, only when [target] is gone from the list.
 */
private suspend fun followPasses(
    listState: LazyListState,
    target: () -> Int?,
    animate: Boolean,
    maxStep: Int,
) {
    repeat(FOLLOW_PASSES) {
        val index = target() ?: return
        val info = listState.layoutInfo
        val follow =
            rowFollow(
                info.visibleItemsInfo.map {
                    ListSlot(it.index, it.offset, it.size, header = it.contentType == "header")
                },
                index,
                info.viewportStartOffset + info.beforeContentPadding,
                info.viewportEndOffset - info.afterContentPadding,
                maxStep,
            )
        when (follow) {
            RowFollow.Stay -> return
            is RowFollow.By -> {
                val px = follow.px.toFloat()
                val moved = if (animate) listState.animateScrollBy(px) else listState.scrollBy(px)
                // At either end of the list: nothing more to scroll.
                if (moved == 0f) return
            }
            is RowFollow.JumpTo -> listState.scrollToItem(follow.index)
        }
    }
    val index = target() ?: return
    if (listState.layoutInfo.visibleItemsInfo.none { it.index == index }) listState.scrollToItem(index)
}
