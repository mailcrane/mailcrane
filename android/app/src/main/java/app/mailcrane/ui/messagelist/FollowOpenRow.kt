package app.mailcrane.ui.messagelist

import android.provider.Settings
import androidx.compose.foundation.gestures.animateScrollBy
import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.platform.LocalContext
import kotlinx.coroutines.flow.first

/** One item the list has laid out: its index, and where it starts and how tall it is, in pixels (#2324). */
internal data class ListSlot(
    val index: Int,
    val offset: Int,
    val size: Int,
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
 * out, a pinned date header among them as one with an index below [firstVisible]: the rows under it are hidden,
 * so the room starts below it. Between [start] and [end] is the list's viewport, as its layout info gives it.
 * A row taller than the room counts as shown while its top is, so a tap on a long one doesn't move the list.
 */
internal fun rowFollow(
    slots: List<ListSlot>,
    firstVisible: Int,
    target: Int,
    start: Int,
    end: Int,
): RowFollow {
    val rows = slots.filter { it.index >= firstVisible }
    if (rows.isEmpty()) return RowFollow.Stay
    // Below the pinned header, if one is: it hides what is under it.
    val top =
        slots.filter { it.index < firstVisible }.maxOfOrNull { it.offset + it.size }?.coerceAtLeast(start) ?: start
    val row = rows.firstOrNull { it.index == target }
    if (row != null) {
        val bottom = row.offset + row.size
        return when {
            row.size > end - top -> if (row.offset in top until end) RowFollow.Stay else RowFollow.By(row.offset - top)
            row.offset < top -> RowFollow.By(row.offset - top)
            bottom > end -> RowFollow.By(bottom - end)
            else -> RowFollow.Stay
        }
    }
    val first = rows.first()
    val last = rows.last()
    // A row or two off either edge, as each J or K is, scrolls there by the rows' usual height rather than jumping.
    val step = (rows.sumOf { it.size } / rows.size).coerceAtLeast(1)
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

/**
 * With the reader beside the list, keeps the open message's row on screen as J and K step through the list
 * (#2324): each time the open message changes, the list scrolls so its row at [targetIndex] shows whole, and only
 * if it doesn't already, so a tap on a row on screen leaves the list as it is. [targetIndex] is null when the
 * message isn't in the list (a page not loaded yet, or one opened from elsewhere): then the list stays put.
 * Keyed on the message, not on its index, so rows that arrive or leave don't move the list on their own; but a
 * row that turns up once the list has loaded (a rotation to two panes with a message open) is shown once, and
 * only once ([followsAgain]).
 * [start] and [end] in [rowFollow] leave out the list's content padding: the space under the last row that keeps it
 * clear of the compose button (#464) is covered by the button.
 */
@Composable
internal fun FollowOpenRow(
    listState: LazyListState,
    openMessageIds: Set<Long>,
    targetIndex: Int?,
) {
    val context = LocalContext.current
    // Animations off (the animator duration scale is 0): it jumps there.
    val animate =
        remember(context) {
            Settings.Global.getFloat(context.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f) != 0f
        }
    val target by rememberUpdatedState(targetIndex)
    val found = targetIndex != null
    // Saved, so a rotation or the list coming back doesn't take it back to the open row the user scrolled away from.
    var followed by rememberSaveable { mutableStateOf(LongArray(0)) }
    // A new open message restarts this, cancelling a scroll still running: holding J, the latest one wins.
    LaunchedEffect(openMessageIds, found) {
        if (!found || !followsAgain(openMessageIds, followed)) return@LaunchedEffect
        followed = openMessageIds.toLongArray()
        // Not laid out yet on the first frame: wait until it is.
        snapshotFlow { listState.layoutInfo.visibleItemsInfo.isNotEmpty() }.first { it }
        repeat(FOLLOW_PASSES) {
            val index = target ?: return@LaunchedEffect
            val info = listState.layoutInfo
            val follow =
                rowFollow(
                    info.visibleItemsInfo.map { ListSlot(it.index, it.offset, it.size) },
                    listState.firstVisibleItemIndex,
                    index,
                    info.viewportStartOffset + info.beforeContentPadding,
                    info.viewportEndOffset - info.afterContentPadding,
                )
            when (follow) {
                RowFollow.Stay -> return@LaunchedEffect
                is RowFollow.By -> {
                    val px = follow.px.toFloat()
                    val moved = if (animate) listState.animateScrollBy(px) else listState.scrollBy(px)
                    // At either end of the list: nothing more to scroll.
                    if (moved == 0f) return@LaunchedEffect
                }
                is RowFollow.JumpTo -> listState.scrollToItem(follow.index)
            }
        }
    }
}
