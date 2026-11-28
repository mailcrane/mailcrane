package app.mailcrane.ui.messagelist

import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.unit.dp
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.ThreadSummary
import kotlinx.coroutines.isActive

/** A row of the list that can be selected: a message row, or a conversation row (M4-14). */
sealed interface RowTarget {
    /** A message row; also a conversation of one message, which shows as one. */
    data class Message(
        val id: Long,
    ) : RowTarget

    /** A conversation row of several messages. */
    data class Thread(
        val id: Long,
    ) : RowTarget
}

/**
 * The list's rows in the order they show, as [Messages] draws them: conversations when grouped (one of a
 * single message, whose message is loaded, is a message row), else messages.
 */
internal fun rowTargets(
    grouped: Boolean,
    messages: List<MessageSummary>,
    threads: List<ThreadSummary>,
): List<RowTarget> {
    if (!grouped || threads.isEmpty()) return messages.map { RowTarget.Message(it.id) }
    val loaded = messages.mapTo(HashSet()) { it.id }
    return threads.map {
        if (it.messageCount <= 1u && it.newestMessageId in loaded) {
            RowTarget.Message(it.newestMessageId)
        } else {
            RowTarget.Thread(it.threadId)
        }
    }
}

internal fun rowTargets(state: MessageListState): List<RowTarget> =
    rowTargets(state.grouped, state.messages, state.threads)

/** The rows from [anchor] to [to] in [order], both included, either way round; empty if either isn't there. */
internal fun rowsBetween(
    order: List<RowTarget>,
    anchor: RowTarget,
    to: RowTarget,
): List<RowTarget> {
    val a = order.indexOf(anchor)
    val b = order.indexOf(to)
    if (a < 0 || b < 0) return emptyList()
    return order.subList(minOf(a, b), maxOf(a, b) + 1)
}

/** A selection: the selected message rows and conversation rows. */
internal data class Selected(
    val messages: Set<Long>,
    val threads: Set<Long>,
)

/**
 * Drag to select (#554): [base] (the selection when the drag began) with every row from [anchor] to [to]
 * selected, or deselected when [select] is false. Worked out from [base] each time, so dragging back
 * gives back the rows it passes again.
 */
internal fun rangeSelection(
    order: List<RowTarget>,
    base: Selected,
    anchor: RowTarget,
    to: RowTarget,
    select: Boolean,
): Selected {
    val range = rowsBetween(order, anchor, to)
    val messages = range.filterIsInstance<RowTarget.Message>().mapTo(HashSet()) { it.id }
    val threads = range.filterIsInstance<RowTarget.Thread>().mapTo(HashSet()) { it.id }
    return if (select) {
        Selected(base.messages + messages, base.threads + threads)
    } else {
        Selected(base.messages - messages, base.threads - threads)
    }
}

/**
 * How fast to scroll, in pixels per frame, with the finger at [y] in a list [height] tall: towards the top
 * or bottom within [edge] of it, faster the nearer it is, up to [max]; 0 elsewhere. The upper half only
 * scrolls up and the lower half only down, so a list shorter than two edges never scrolls the wrong way.
 */
internal fun edgeScrollSpeed(
    y: Float,
    height: Float,
    edge: Float,
    max: Float,
): Float {
    if (edge <= 0f || height <= 0f) return 0f
    return if (y < height / 2) {
        if (y < edge) -max * (1f - y.coerceAtLeast(0f) / edge) else 0f
    } else {
        if (y > height - edge) max * (1f - (height - y).coerceAtLeast(0f) / edge) else 0f
    }
}

/**
 * [edgeScrollSpeed] for a drag that began at [startY]: 0 until the finger has moved more than [slop] from
 * there, so a long-press on a row at the edge doesn't set the list scrolling on its own (#554 review).
 */
internal fun dragScrollSpeed(
    startY: Float,
    y: Float,
    height: Float,
    edge: Float,
    max: Float,
    slop: Float,
): Float = if (kotlin.math.abs(y - startY) <= slop) 0f else edgeScrollSpeed(y, height, edge, max)

/** A list item as laid out: its key, its top relative to the list, and its height. */
internal data class LaidOutItem(
    val key: Any,
    val offset: Int,
    val size: Int,
)

/**
 * The row under [y], from [items] as laid out: null when nothing is there, or when a header covers [y]. A
 * pinned date header is drawn over the row beneath it, so that row is hidden and must not be picked (#554
 * review).
 */
internal fun targetAtY(
    items: List<LaidOutItem>,
    y: Float,
    targetOf: (Any) -> RowTarget?,
): RowTarget? {
    val covering = items.filter { y >= it.offset && y < it.offset + it.size }
    if (covering.isEmpty()) return null
    val targets = covering.map { targetOf(it.key) }
    if (targets.any { it == null }) return null
    return targets.first()
}

/** How close to the top or bottom the finger starts the list scrolling. */
private val AUTO_SCROLL_EDGE = 64.dp

/** The fastest auto-scroll, per frame. */
private val AUTO_SCROLL_MAX = 24.dp

/**
 * Drag to select on a list (#554): a long-press on a row calls [onStart] with it, and while the finger then
 * moves up or down, [onDragTo] with the row under it, scrolling the list near its top and bottom edges.
 * [onEnd] follows when the finger lifts. A drag that doesn't start with a long-press scrolls the list as
 * usual. [targetOf] names the row for a list item's key, or null for anything else (a date header).
 */
@Composable
internal fun Modifier.dragToSelect(
    listState: LazyListState,
    targetOf: (Any) -> RowTarget?,
    onStart: (RowTarget) -> Unit,
    onDragTo: (RowTarget) -> Unit,
    onEnd: () -> Unit,
): Modifier {
    val haptics = LocalHapticFeedback.current
    val density = LocalDensity.current
    val edge = with(density) { AUTO_SCROLL_EDGE.toPx() }
    val maxSpeed = with(density) { AUTO_SCROLL_MAX.toPx() }
    val currentTargetOf by rememberUpdatedState(targetOf)
    val currentOnStart by rememberUpdatedState(onStart)
    val currentOnDragTo by rememberUpdatedState(onDragTo)
    val currentOnEnd by rememberUpdatedState(onEnd)
    var speed by remember { mutableFloatStateOf(0f) }
    var fingerY by remember { mutableFloatStateOf(0f) }
    var dragging by remember { mutableStateOf(false) }

    fun targetAt(y: Float): RowTarget? =
        targetAtY(
            listState.layoutInfo.visibleItemsInfo.map { LaidOutItem(it.key, it.offset, it.size) },
            y,
            currentTargetOf,
        )

    // While the finger rests near an edge, the list keeps scrolling, one step a frame, and the rows passing
    // under it join in. Frames are asked for only while there is a speed: a finger resting elsewhere asks for
    // none, so the screen can go idle.
    val scrolling = dragging && speed != 0f
    LaunchedEffect(scrolling) {
        if (!scrolling) return@LaunchedEffect
        while (isActive) {
            withFrameNanos { }
            val step = speed
            if (step == 0f) break
            // At the list's end there is nothing left to scroll: stop asking for frames.
            if (listState.scrollBy(step) == 0f) break
            targetAt(fingerY)?.let { currentOnDragTo(it) }
        }
    }

    // Watched in the Initial pass, before the rows and the list see the touch: once the long-press has
    // started a selection, every later event of that touch is consumed, so the release isn't a row's tap
    // (which would toggle the row straight back) and the moves don't scroll the list.
    return pointerInput(listState) {
        awaitEachGesture {
            val down = awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
            // Up or moved away before the timeout: a tap, a swipe or a scroll, left to the rows and the list.
            val notLong =
                withTimeoutOrNull(viewConfiguration.longPressTimeoutMillis) {
                    var over = false
                    while (!over) {
                        val change =
                            awaitPointerEvent(
                                PointerEventPass.Initial,
                            ).changes.firstOrNull { it.id == down.id }
                        over = change == null ||
                            !change.pressed ||
                            (change.position - down.position).getDistance() > viewConfiguration.touchSlop
                    }
                    true
                }
            if (notLong != null) return@awaitEachGesture
            val target = targetAt(down.position.y) ?: return@awaitEachGesture
            haptics.performHapticFeedback(HapticFeedbackType.LongPress)
            fingerY = down.position.y
            currentOnStart(target)
            dragging = true
            try {
                while (true) {
                    val change =
                        awaitPointerEvent(PointerEventPass.Initial).changes.firstOrNull { it.id == down.id } ?: break
                    change.consume()
                    if (!change.pressed) break
                    fingerY = change.position.y
                    speed =
                        dragScrollSpeed(
                            down.position.y,
                            fingerY,
                            listState.layoutInfo.viewportSize.height
                                .toFloat(),
                            edge,
                            maxSpeed,
                            viewConfiguration.touchSlop,
                        )
                    targetAt(fingerY)?.let { currentOnDragTo(it) }
                }
            } finally {
                speed = 0f
                dragging = false
                currentOnEnd()
            }
        }
    }
}
