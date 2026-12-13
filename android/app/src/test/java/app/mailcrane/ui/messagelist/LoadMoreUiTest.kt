package app.mailcrane.ui.messagelist

import android.app.Application
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.material3.SnackbarHostState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createComposeRule
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.ui.theme.MailcraneTheme
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.time.ZonedDateTime

/**
 * At the end of the list, older mail is asked for again once the read that stopped the last ask ends (#2172): a
 * reload after new mail can leave the number of rows as it was, with the end still on screen.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class LoadMoreUiTest {
    @get:Rule
    val compose = createComposeRule()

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

    private var state by mutableStateOf(MessageListState(messages = (1..60L).map(::message), isLoading = false))
    private var asks = 0

    /** The list at its last row, with the asks it made getting there counted from zero. */
    private fun showAtTheEnd() {
        val listState = LazyListState()
        compose.setContent {
            MailcraneTheme {
                MessageListContent(
                    state = state,
                    title = "Inbox",
                    snackbar = SnackbarHostState(),
                    onRefresh = {},
                    onLoadMore = { asks++ },
                    listState = listState,
                )
            }
        }
        compose.waitForIdle()
        compose.runOnIdle { runBlocking { listState.scrollToItem(listState.layoutInfo.totalItemsCount - 1) } }
        compose.waitForIdle()
        asks = 0
    }

    /** [change] applied to the state the list shows, then composed. */
    private fun shown(change: (MessageListState) -> MessageListState) {
        compose.runOnIdle { state = change(state) }
        compose.waitForIdle()
    }

    @Test
    fun theEndAsksAgainWhenTheLoadThatStoppedItEndsWithTheSameRowCount() {
        showAtTheEnd()
        // A load runs; a reload after new mail ends it with as many rows as before, the end still on screen.
        shown { it.copy(isLoadingOlder = true) }
        val during = asks
        shown { it.copy(isLoadingOlder = false, messages = listOf(message(0)) + it.messages.dropLast(1)) }
        assertEquals("asks once the load ends", during + 1, asks)
    }

    @Test
    fun aLoadThatAddsRowsAsksOnceMoreIfTheEndIsStillNear() {
        showAtTheEnd()
        // The load's own reload adds a few rows while it still runs: that ask is dropped, so one follows its end.
        shown { it.copy(isLoadingOlder = true) }
        shown { it.copy(messages = it.messages + (61..63L).map(::message)) }
        val during = asks
        shown { it.copy(isLoadingOlder = false) }
        assertEquals(during + 1, asks)
    }

    @Test
    fun aFailedLoadIsNotAskedAgainByItself() {
        showAtTheEnd()
        repeat(3) {
            shown { it.copy(isLoadingOlder = true) }
            shown { it.copy(isLoadingOlder = false, olderFailed = true) }
        }
        assertEquals("no ask after a failure", 0, asks)
    }

    @Test
    fun aBusyLoadAsksAgainOnlyOnceAReadWorks() {
        // #2172 review: BUSY says nothing; the end doesn't ask while the sync runs, and asks once a read clears it.
        showAtTheEnd()
        repeat(3) {
            shown { it.copy(isLoadingOlder = true) }
            shown { it.copy(isLoadingOlder = false, olderBusy = true, olderLoadsEnded = it.olderLoadsEnded + 1) }
        }
        assertEquals("no ask while busy", 0, asks)
        shown { it.copy(olderBusy = false) }
        assertEquals("asks once a read works", 1, asks)
    }

    @Test
    fun aLoadThatStartsAndEndsInOneFrameAsksAgain() {
        // #2172 self-review: both changes land in one frame, so idle never changes; the loads ended do.
        showAtTheEnd()
        shown { it.copy(olderLoadsEnded = it.olderLoadsEnded + 1) }
        assertEquals(1, asks)
    }

    @Test
    fun theFoldersEndIsNotAskedAgain() {
        showAtTheEnd()
        repeat(3) {
            shown { it.copy(isLoadingOlder = true) }
            shown { it.copy(isLoadingOlder = false, endReached = true) }
        }
        assertEquals("no ask at the folder's end", 0, asks)
    }

    @Test
    fun aListAwayFromItsEndDoesNotAsk() {
        val listState = LazyListState()
        compose.setContent {
            MailcraneTheme {
                MessageListContent(
                    state = state,
                    title = "Inbox",
                    snackbar = SnackbarHostState(),
                    onRefresh = {},
                    onLoadMore = { asks++ },
                    listState = listState,
                )
            }
        }
        compose.waitForIdle()
        asks = 0
        shown { it.copy(isLoadingOlder = true) }
        shown { it.copy(isLoadingOlder = false) }
        assertEquals(0, asks)
    }
}
