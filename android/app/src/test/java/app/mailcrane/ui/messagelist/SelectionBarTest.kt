package app.mailcrane.ui.messagelist

import android.app.Application
import android.content.Context
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.a11y.assertAccessible
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.ui.message.DrawnIconKey
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.time.ZonedDateTime

/**
 * #1340: the selection bar shows the count in full ("1 selected", "120 selected") and offers Select all. Archive,
 * Delete, Read and Flag stay in the bar while the count has room, Flag the first to move into More (#1757); Move to…,
 * Colour flags and Select all are in More. Native graphics, so the title's text is measured with a real font.
 */
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB-w411dp-h891dp")
class SelectionBarTest {
    @get:Rule
    val compose = createComposeRule()

    private val context: Context = ApplicationProvider.getApplicationContext()

    private fun text(id: Int) = context.getString(id)

    private val now = ZonedDateTime.now().toEpochSecond()

    private fun message(id: Long) =
        MessageSummary(
            priority = Priority.NORMAL,
            id = id,
            fromName = "Sender $id",
            fromAddr = "sender$id@example.org",
            subject = "Subject $id",
            snippet = "",
            date = now - id,
            isSeen = true,
            isFlagged = false,
            hasAttachments = false,
        )

    private var fontScale by mutableFloatStateOf(1f)
    private var width by mutableStateOf(411.dp)
    private var state by mutableStateOf(MessageListState(isLoading = false))

    /** #3025: whether the selection has senders to block. */
    private var canBlock by mutableStateOf(false)

    /** Each handler's name, once per call. */
    private val calls = mutableListOf<String>()

    /** [loaded] rows in the list, the first [selected] of them selected. */
    private fun select(
        selected: Int,
        loaded: Int = 150,
    ) {
        state =
            MessageListState(
                messages = (1L..loaded).map(::message),
                isLoading = false,
                selectedMessages = (1L..selected).toSet(),
            )
    }

    private fun show() =
        compose.setContent {
            val base = LocalDensity.current
            CompositionLocalProvider(LocalDensity provides Density(base.density, fontScale)) {
                MailcraneTheme {
                    // Clamped to the window: a test of a wider bar widens the window too (+w600dp).
                    Box(Modifier.width(width)) {
                        SelectionTopBar(
                            state,
                            SelectionHandlers(
                                onClear = { calls += "clear" },
                                onAction = { calls += it.name },
                                onMove = { calls += "move" },
                                onColourFlags = { calls += "colours" },
                                onSelectAll = { calls += "all" },
                                onBlockSender =
                                    {
                                        calls += "block"
                                        Unit
                                    }.takeIf { canBlock },
                            ),
                        )
                    }
                }
            }
        }

    private fun count(n: Int) = context.resources.getQuantityString(R.plurals.bulk_selected_count, n, n)

    private fun titleLayout(n: Int): TextLayoutResult {
        val layouts = mutableListOf<TextLayoutResult>()
        compose
            .onNodeWithText(count(n))
            .fetchSemanticsNode()
            .config[SemanticsActions.GetTextLayoutResult]
            .action
            ?.invoke(layouts)
        return layouts.single()
    }

    private fun inBar(label: String) =
        compose.onAllNodesWithContentDescription(label).fetchSemanticsNodes().isNotEmpty()

    private val more get() = text(R.string.message_more)

    private fun openMore() {
        compose.onNodeWithContentDescription(more).performClick()
        compose.waitForIdle()
    }

    private fun inMenu(label: String) = compose.onAllNodesWithText(label).fetchSemanticsNodes().isNotEmpty()

    /** #3025: Block sender is in More only when the core offers somebody to block. */
    @Test
    fun blockSenderIsOfferedOnlyWithSendersToBlock() {
        select(2)
        show()
        openMore()
        assertFalse(inMenu(text(R.string.block_sender_action)))
        canBlock = true
        compose.waitForIdle()
        compose.onNodeWithText(text(R.string.block_sender_action)).performClick()
        assertEquals(listOf("block"), calls)
    }

    /** Fails on main: six actions leave "1 selected" about 50 dp, so it reads "1 se…". */
    @Test
    fun theCountIsShownInFullAtBothScales() {
        show()
        for ((barWidth, scale) in listOf(360.dp to 1f, 411.dp to 2f)) {
            for (n in listOf(1, 120)) {
                width = barWidth
                fontScale = scale
                select(n)
                compose.waitForIdle()
                val layout = titleLayout(n)
                assertFalse("\"${count(n)}\" ellipsized at $barWidth, ${scale}x", layout.isLineEllipsized(0))
                compose.assertAccessible("selection bar at $barWidth, ${scale}x, $n selected", needsHeading = false)
            }
        }
    }

    /** The last resort: a 3-digit count at 200 % on 320 dp may end in an ellipsis, but its number stays whole. */
    @Test
    fun theNumberStaysWhenTheCountCanNotFit() {
        width = 320.dp
        fontScale = 2f
        select(120)
        show()
        val layout = titleLayout(120)
        assertTrue("the number shows", layout.getLineEnd(0, visibleEnd = true) >= "120".length)
        compose.assertAccessible("selection bar at 320dp, 2x", needsHeading = false)
    }

    /**
     * With room to spare (a 600 dp tablet pane or landscape), Archive, Delete, Read and Flag are all in the bar, so
     * Flag is one tap as before #1340 (#1757); the rest is in More, each still wired.
     */
    @Test
    @Config(qualifiers = "+w600dp")
    fun theBarKeepsArchiveDeleteReadAndFlagAndMoreHoldsTheRest() {
        width = 600.dp
        select(1)
        show()
        val barActions =
            listOf(
                R.string.message_archive,
                R.string.message_delete,
                R.string.message_mark_unread,
                R.string.message_flag,
            )
        for (label in barActions) {
            assertTrue(text(label), inBar(text(label)))
        }
        for (label in listOf(R.string.message_move, R.string.colour_flags_action, R.string.bulk_select_all)) {
            assertFalse(text(label), inBar(text(label)))
        }
        for (label in barActions) compose.onNodeWithContentDescription(text(label)).performClick()
        for (label in listOf(R.string.message_move, R.string.colour_flags_action, R.string.bulk_select_all)) {
            openMore()
            compose.onNodeWithText(text(label)).performClick()
            compose.waitForIdle()
            assertFalse("the menu closes", inMenu(text(label)))
        }
        assertEquals(listOf("ARCHIVE", "DELETE", "UNREAD", "FLAG", "move", "colours", "all"), calls)
    }

    /**
     * Whole pixels, as the layout rounds them: at 2.625 the title's 4 dp each side is 11 px, not 10.5, so a bar one
     * pixel short of Clear, the edges, the padding and one slot gets none.
     */
    @Test
    fun slotsCountTheTitlePaddingInWholePixels() {
        val density = Density(2.625f)
        // 11 px edge + 126 px Clear + 11 + 11 px title padding + 126 px slot + 11 px edge = 296 px.
        assertEquals(1, selectionSlots((296 / 2.625f).dp, titlePx = 0, density))
        assertEquals(0, selectionSlots((295 / 2.625f).dp, titlePx = 0, density))
        assertEquals(1, selectionSlots((396 / 2.625f).dp, titlePx = 100, density))
        assertEquals(0, selectionSlots((395 / 2.625f).dp, titlePx = 100, density))
    }

    /** On a 320 dp phone the count needs the room: Flag, the reader's first to go after Snooze, is in More. */
    @Test
    fun flagMovesIntoMoreWhenTheCountNeedsTheRoom() {
        width = 320.dp
        select(120)
        show()
        assertFalse(inBar(text(R.string.message_flag)))
        openMore()
        assertTrue(inMenu(text(R.string.message_flag)))
        assertEquals(R.drawable.ic_mc_star, drawnIn(R.string.message_flag))
        compose.onNodeWithText(text(R.string.message_flag)).performClick()
        assertEquals(listOf("FLAG"), calls)
        // Every selected row flagged: More offers Remove flag with the filled star, as the reader does (#1370).
        state = state.copy(messages = state.messages.map { it.copy(isFlagged = true) })
        openMore()
        assertEquals(R.drawable.ic_mc_star_filled, drawnIn(R.string.message_unflag))
        compose.onNodeWithText(text(R.string.message_unflag)).performClick()
        assertEquals(listOf("FLAG", "UNFLAG"), calls)
    }

    /** The icon the More item labelled [label] draws. */
    private fun drawnIn(label: Int) = compose.onNodeWithText(text(label)).fetchSemanticsNode().config[DrawnIconKey]

    /** #1757: every More item has a leading icon, Select all's a ticked box, so the labels line up. */
    @Test
    fun everyMenuItemHasAnIcon() {
        width = 320.dp
        select(120)
        show()
        openMore()
        for (label in listOf(R.string.message_move, R.string.colour_flags_action, R.string.bulk_select_all)) {
            val node = compose.onNodeWithText(text(label)).fetchSemanticsNode()
            assertTrue(text(label), node.config.contains(DrawnIconKey))
        }
        assertEquals(R.drawable.ic_mc_select_all, drawnIn(R.string.bulk_select_all))
    }

    @Test
    fun selectAllIsHiddenWhenEveryLoadedRowIsSelected() {
        select(3, loaded = 3)
        show()
        openMore()
        assertTrue(inMenu(text(R.string.message_move)))
        assertFalse(inMenu(text(R.string.bulk_select_all)))
    }

    /** Every action is in the bar or in More at any width and scale, and the count is never cut while it can fit. */
    @Test
    @Config(qualifiers = "+w600dp")
    fun everyActionIsReachableAtEveryWidth() {
        show()
        val actions =
            listOf(
                R.string.message_archive,
                R.string.message_delete,
                R.string.message_mark_unread,
                R.string.message_flag,
                R.string.message_move,
                R.string.colour_flags_action,
                R.string.bulk_select_all,
            ).map(::text)
        for (barWidth in listOf<Dp>(320.dp, 360.dp, 411.dp, 600.dp)) {
            for (scale in listOf(1f, 1.3f, 2f)) {
                width = barWidth
                fontScale = scale
                select(12)
                compose.waitForIdle()
                val bar = actions.filter(::inBar)
                openMore()
                val menu = actions.filter(::inMenu)
                assertEquals("$barWidth, ${scale}x", actions.toSet(), (bar + menu).toSet())
                // Close More by picking an item that's always in it.
                compose.onNodeWithText(text(R.string.message_move)).performClick()
                compose.waitForIdle()
            }
        }
    }
}
