package app.mailcrane.ui.components

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.material3.SnackbarHostState
import androidx.compose.ui.semantics.SemanticsNode
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeUp
import app.mailcrane.core.FolderRole
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.settings.SwipeAction
import app.mailcrane.ui.folders.FolderDrawer
import app.mailcrane.ui.messagelist.MessageListContent
import app.mailcrane.ui.messagelist.MessageListState
import app.mailcrane.ui.messagelist.SwipeHandlers
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.time.ZonedDateTime
import kotlin.math.abs

/**
 * #905: a tap as a list comes to rest after a fling opens the row under it; a tap while it still moves fast
 * only stops it. Before, the first tap after a fling did nothing for a few hundred milliseconds after the
 * list looked stopped, in the drawer and the message list.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class TapThroughFlingTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val folders =
        listOf(folder(1, "INBOX", FolderRole.INBOX)) + (2L..80L).map { folder(it, "Folder $it", null) }

    private fun folder(
        id: Long,
        name: String,
        role: FolderRole?,
    ) = FolderSummary(id = id, displayName = name, role = role, depth = 0u, unreadCount = 0u)

    private val now = ZonedDateTime.now().toEpochSecond()

    private fun message(id: Long) =
        MessageSummary(
            priority = Priority.NORMAL,
            id = id,
            fromName = "Sender $id",
            fromAddr = "sender$id@example.org",
            subject = "Subject $id",
            snippet = "",
            date = now - id * 60,
            isSeen = true,
            isFlagged = false,
            hasAttachments = false,
        )

    private val opened = mutableListOf<Long>()
    private val swiped = mutableListOf<Long>()

    private fun showDrawer() =
        compose.setContent {
            MailcraneTheme { FolderDrawer(folders = folders, selectedFolderId = 1, onSelect = { opened += it }) }
        }

    private fun showMessages() =
        compose.setContent {
            MailcraneTheme {
                MessageListContent(
                    state = MessageListState(messages = (1L..80L).map(::message), isLoading = false),
                    title = "Inbox",
                    snackbar = SnackbarHostState(),
                    onRefresh = {},
                    onLoadMore = {},
                    onOpenMessage = { opened += it },
                    swipe =
                        SwipeHandlers(
                            right = SwipeAction.FLAG,
                            left = SwipeAction.ARCHIVE,
                            onSwipe = { message, _ -> swiped += message.id },
                        ),
                )
            }
        }

    /** Where each clickable row is now, by semantics id. */
    private fun rows(): Map<Int, Float> =
        compose
            .onAllNodes(hasClickAction())
            .fetchSemanticsNodes()
            .associate { node: SemanticsNode -> node.id to node.positionInRoot.y }

    /** A fast swipe up the middle of the screen: a fling. */
    private fun fling() {
        compose.onRoot().performTouchInput {
            swipeUp(startY = height * 0.85f, endY = height * 0.25f, durationMillis = 60)
        }
    }

    /**
     * Advances frame by frame until the rows move under half a pixel a frame: the list looks stopped. Half a
     * pixel, not one: at the tests' density (1.0) FLING_STOP_SPEED is about 0.67 px a frame, and a tap above it
     * may still only stop the fling, as it should.
     */
    private fun untilItLooksStopped() {
        var before = rows()
        // Stopped only after it was seen moving: the first frames after the swipe may not have moved yet,
        // and a tap then lands on a fast fling (the guard's case).
        var moving = false
        repeat(600) {
            compose.mainClock.advanceTimeByFrame()
            val after = rows()
            val moved =
                after.keys
                    .intersect(before.keys)
                    .maxOfOrNull { abs(after.getValue(it) - before.getValue(it)) } ?: 0f
            if (moved >= 2f) moving = true
            if (moving && moved < 0.5f) return
            before = after
        }
        error(if (moving) "still moving after 600 frames" else "the swipe didn't fling")
    }

    /** Taps the clickable row in the middle of the screen, as a finger would, and lets it settle. */
    private fun tapTheMiddleRow() {
        val mid =
            compose
                .onAllNodes(hasClickAction())
                .fetchSemanticsNodes()
                .sortedBy { it.positionInRoot.y }
                .let { it[it.size / 2] }
        compose.onNode(SemanticsMatcher("node ${mid.id}") { it.id == mid.id }).performClick()
        compose.mainClock.advanceTimeBy(500)
    }

    @Test
    fun inTheDrawerATapAsTheListComesToRestOpensTheRow() {
        showDrawer()
        compose.mainClock.autoAdvance = false
        fling()
        untilItLooksStopped()
        tapTheMiddleRow()
        assertEquals("opened once, on the first tap", 1, opened.size)
    }

    @Test
    fun inTheDrawerATapDuringAFastFlingOnlyStopsIt() {
        showDrawer()
        compose.mainClock.autoAdvance = false
        fling()
        compose.mainClock.advanceTimeByFrame()
        tapTheMiddleRow()
        assertTrue("stopped, nothing opened", opened.isEmpty())
    }

    @Test
    fun inTheDrawerATapWithNoScrollOpensOnce() {
        showDrawer()
        // A folder row says its name for TalkBack; its visible text is silent.
        compose.onNodeWithContentDescription("Folder 3").performClick()
        assertEquals(listOf(3L), opened)
    }

    @Test
    fun inTheMessageListATapAsTheListComesToRestOpensTheMessageAndStartsNoSwipe() {
        showMessages()
        compose.mainClock.autoAdvance = false
        fling()
        untilItLooksStopped()
        tapTheMiddleRow()
        assertEquals("opened once, on the first tap", 1, opened.size)
        assertTrue("no swipe", swiped.isEmpty())
    }

    @Test
    fun inTheMessageListATapDuringAFastFlingOnlyStopsIt() {
        showMessages()
        compose.mainClock.autoAdvance = false
        fling()
        compose.mainClock.advanceTimeByFrame()
        tapTheMiddleRow()
        assertTrue("stopped, nothing opened", opened.isEmpty())
    }
}
