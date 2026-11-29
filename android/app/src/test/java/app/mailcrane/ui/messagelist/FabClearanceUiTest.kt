package app.mailcrane.ui.messagelist

import android.app.Application
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.SnackbarHostState
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.layout.LookaheadScope
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.unit.Density
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.ui.theme.MailcraneTheme
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.time.ZonedDateTime

/** At the end of the list, the last row scrolls clear of the compose button (#464). */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class FabClearanceUiTest {
    @get:Rule
    val compose = createComposeRule()

    private val now = ZonedDateTime.now().toEpochSecond()
    private val count = 30L

    private fun message(id: Long) =
        MessageSummary(
            priority = Priority.NORMAL,
            id = id,
            fromName = "Sender $id",
            fromAddr = "sender$id@example.org",
            // The oldest message comes last; its subject is unique so the test can find its row.
            subject = if (id == count) "Final row" else "Subject $id",
            snippet = "",
            date = now - id * 60,
            isSeen = true,
            isFlagged = true,
            hasAttachments = true,
        )

    private val state = MessageListState(messages = (1..count).map(::message), isLoading = false)

    private fun showScrolledToEnd(
        fontScale: Float,
        selecting: Boolean = false,
    ) {
        val listState = LazyListState()
        val shown = if (selecting) state.copy(selectedMessages = setOf(1L)) else state
        compose.setContent {
            val base = LocalDensity.current
            CompositionLocalProvider(LocalDensity provides Density(base.density, fontScale)) {
                MailcraneTheme {
                    MessageListContent(
                        state = shown,
                        title = "Inbox",
                        snackbar = SnackbarHostState(),
                        onRefresh = {},
                        onLoadMore = {},
                        listState = listState,
                        onCompose = {},
                    )
                }
            }
        }
        compose.waitForIdle()
        // Far past the last item: the list stops at its real end, end padding included.
        compose.runOnIdle {
            runBlocking { listState.scrollToItem(listState.layoutInfo.totalItemsCount - 1, 100_000) }
        }
        compose.waitForIdle()
    }

    private fun lastRowBottom(): Float =
        compose
            .onNode(hasContentDescription("Final row", substring = true))
            .getBoundsInRoot()
            .bottom
            .value

    private fun fabTop(): Float {
        val label = ApplicationProvider.getApplicationContext<Application>().getString(R.string.compose_fab)
        return compose
            .onNode(hasContentDescription(label) and hasClickAction())
            .getBoundsInRoot()
            .top
            .value
    }

    @Test
    fun theLastRowEndsAboveTheComposeButton() {
        showScrolledToEnd(fontScale = 1f)
        val bottom = lastRowBottom()
        val top = fabTop()
        assertTrue("last row ends at $bottom dp, compose button starts at $top dp", bottom <= top)
    }

    @Test
    fun theLastRowEndsAboveTheComposeButtonAtLargeText() {
        showScrolledToEnd(fontScale = 2f)
        val bottom = lastRowBottom()
        val top = fabTop()
        assertTrue("last row ends at $bottom dp, compose button starts at $top dp", bottom <= top)
    }

    /**
     * #471 review: a list restored at its end (Back from a message, another folder, rotation) keeps the
     * last row clear on its first frame, so its saved scroll position isn't clamped to a shorter end.
     */
    @Test
    fun aListRestoredAtItsEndKeepsTheLastRowClear() {
        val restoration = StateRestorationTester(compose)
        lateinit var listState: LazyListState
        restoration.setContent {
            listState = rememberLazyListState()
            MailcraneTheme {
                MessageListContent(
                    state = state,
                    title = "Inbox",
                    snackbar = SnackbarHostState(),
                    onRefresh = {},
                    onLoadMore = {},
                    listState = listState,
                    onCompose = {},
                )
            }
        }
        compose.waitForIdle()
        compose.runOnIdle {
            runBlocking { listState.scrollToItem(listState.layoutInfo.totalItemsCount - 1, 100_000) }
        }
        compose.waitForIdle()
        restoration.emulateSavedInstanceStateRestore()
        compose.waitForIdle()
        val bottom = lastRowBottom()
        val top = fabTop()
        assertTrue("restored: last row ends at $bottom dp, compose button starts at $top dp", bottom <= top)
    }

    /** #471 review: starting selection at the end keeps the end space, so the rows don't jump. */
    @Test
    fun whileSelectingTheEndSpaceStays() {
        showScrolledToEnd(fontScale = 1f, selecting = true)
        val label = ApplicationProvider.getApplicationContext<Application>().getString(R.string.compose_fab)
        compose.onNode(hasContentDescription(label) and hasClickAction()).assertDoesNotExist()
        val rootBottom =
            compose
                .onRoot()
                .getBoundsInRoot()
                .bottom
                .value
        val gap = rootBottom - lastRowBottom()
        assertTrue("last row ends $gap dp above the bottom; the button's space is kept", gap >= 56f)
    }

    /** #497: inside a lookahead scope, as in the app (`MailHome`'s shared transition), only that pass counts. */
    @Test
    fun theLastRowEndsAboveTheComposeButtonInALookaheadScope() {
        val listState = LazyListState()
        compose.setContent {
            MailcraneTheme {
                LookaheadScope {
                    MessageListContent(
                        state = state,
                        title = "Inbox",
                        snackbar = SnackbarHostState(),
                        onRefresh = {},
                        onLoadMore = {},
                        listState = listState,
                        onCompose = {},
                    )
                }
            }
        }
        compose.waitForIdle()
        compose.runOnIdle {
            runBlocking { listState.scrollToItem(listState.layoutInfo.totalItemsCount - 1, 100_000) }
        }
        compose.waitForIdle()
        val bottom = lastRowBottom()
        val top = fabTop()
        assertTrue("lookahead: last row ends at $bottom dp, compose button starts at $top dp", bottom <= top)
    }

    /** #497: a long-press at the end starts selection without moving the rows under the finger. */
    @Test
    fun startingSelectionAtTheEndDoesNotMoveTheRows() {
        val listState = LazyListState()
        var shown by mutableStateOf(state)
        compose.setContent {
            MailcraneTheme {
                MessageListContent(
                    state = shown,
                    title = "Inbox",
                    snackbar = SnackbarHostState(),
                    onRefresh = {},
                    onLoadMore = {},
                    listState = listState,
                    onCompose = {},
                )
            }
        }
        compose.waitForIdle()
        compose.runOnIdle {
            runBlocking { listState.scrollToItem(listState.layoutInfo.totalItemsCount - 1, 100_000) }
        }
        compose.waitForIdle()
        val before = lastRowBottom()
        shown = state.copy(selectedMessages = setOf(1L))
        compose.waitForIdle()
        assertEquals("the last row stays put", before, lastRowBottom(), 0.5f)
    }

    /**
     * #497: the button's height is saved in dp, so a list restored at another density (Display size, another
     * display) gets the same end space on its first frame, before the button is measured again. Saved in px,
     * 147 px was 56 dp at density 2.625 but would come back as 42 dp at 3.5.
     */
    @Test
    fun theSavedButtonHeightIsTheSameAtAnyDensity() {
        val saved = savedFabHeight(147, Density(2.625f))
        assertEquals(56f, saved, 0.01f)
        assertEquals(saved, savedFabHeight(196, Density(3.5f)), 0.01f)
    }
}
