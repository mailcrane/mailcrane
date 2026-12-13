package app.mailcrane.ui.messagelist

import android.app.Application
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.material3.SnackbarHostState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeUp
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.ui.ComposeOrMailbox
import app.mailcrane.ui.LazyListSetup
import app.mailcrane.ui.theme.MailcraneTheme
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.time.ZonedDateTime

/**
 * A long list composes only the rows near the screen (#2171): a jump to its end, a reload that moves every row by
 * one and the next page arriving each compose at most the visible rows plus [SLACK], never the whole list.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class LongListCompositionTest {
    @get:Rule
    val compose = createComposeRule()

    private val now = ZonedDateTime.now().toEpochSecond()

    /** Message [id], [apart] seconds older than the one before it. */
    private fun message(
        id: Long,
        apart: Long,
    ) = MessageSummary(
        priority = Priority.NORMAL,
        id = id,
        accountId = 1,
        fromName = "Sender $id",
        fromAddr = "sender$id@example.org",
        subject = "Subject $id",
        snippet = "",
        date = now - id * apart,
        isSeen = true,
        isFlagged = false,
        hasAttachments = false,
    )

    /** Counts the rows composed: each message row looks its account's label up as it composes. */
    private class CountingLabels : AbstractMap<Long, String>() {
        var reads = 0
        override val entries: Set<Map.Entry<Long, String>> = emptySet()

        override fun get(key: Long): String? {
            reads++
            return null
        }
    }

    private val labels = CountingLabels()

    /** As the app does before any screen shows (#2171). */
    @Before
    fun prefetchAsTheAppDoes() = LazyListSetup.init()

    /** The steps that composed more than their bound, asserted once a run ends, so every step is printed. */
    private val overs = mutableListOf<String>()

    @After
    fun noStepComposedTooMany() = assertTrue(overs.joinToString("\n"), overs.isEmpty())

    private val listState = LazyListState()
    private lateinit var state: androidx.compose.runtime.MutableState<MessageListState>

    private fun show(
        rows: Int,
        apart: Long,
    ) {
        state =
            mutableStateOf(
                MessageListState(messages = (1..rows.toLong()).map { message(it, apart) }, isLoading = false),
            )
        compose.setContent {
            MailcraneTheme {
                // As the app shows it: the mailbox inside the compose button's shared transition, a lookahead scope
                // (ComposeOrMailbox), where the list's rows are composed in an approach pass as well.
                ComposeOrMailbox(
                    composing = false,
                    compose = {},
                    mailbox = { modifier ->
                        Box(modifier) {
                            MessageListContent(
                                state = state.value,
                                title = "Inbox",
                                snackbar = SnackbarHostState(),
                                onRefresh = {},
                                onLoadMore = {},
                                listState = listState,
                                accountLabels = labels,
                            )
                        }
                    },
                )
            }
        }
        compose.waitForIdle()
    }

    private fun visibleRows() = listState.layoutInfo.visibleItemsInfo.count { it.contentType == "message" }

    /**
     * The rows [step] composes, checked against the bound: the rows on screen plus [SLACK], and for a scroll
     * ([travelled]) the rows it passed on the way.
     */
    private fun assertBounded(
        what: String,
        travelled: Boolean = false,
        step: () -> Unit,
    ) {
        val from = listState.firstVisibleItemIndex
        labels.reads = 0
        step()
        compose.waitForIdle()
        compose.mainClock.advanceTimeBy(2_000)
        compose.waitForIdle()
        val passed = if (travelled) kotlin.math.abs(listState.firstVisibleItemIndex - from) else 0
        val bound = passed + visibleRows() + SLACK
        println("#2171 $what: ${labels.reads} rows composed, bound $bound")
        if (labels.reads > bound) overs += "$what composed ${labels.reads} rows, more than $bound"
    }

    private fun jumpToTheEnd() =
        compose.runOnIdle { runBlocking { listState.scrollToItem(listState.layoutInfo.totalItemsCount - 1) } }

    private fun fling() {
        compose.onRoot().performTouchInput {
            swipeUp(startY = bottom * 0.9f, endY = bottom * 0.2f, durationMillis = 100)
        }
    }

    private fun checkLongList(apart: Long) {
        show(rows = 2_000, apart = apart)
        repeat(5) { assertBounded("fling ${it + 1}", travelled = true) { fling() } }
        assertBounded("new mail while flung", travelled = true) {
            fling()
            compose.runOnIdle {
                val s = state.value
                state.value = s.copy(messages = listOf(message(-1, apart)) + s.messages)
            }
        }
        assertBounded("a jump to the end") { jumpToTheEnd() }
        assertBounded("new mail at the top") {
            compose.runOnIdle {
                val s = state.value
                state.value = s.copy(messages = listOf(message(0, apart)) + s.messages)
            }
        }
        assertBounded("a load starting") { compose.runOnIdle { state.value = state.value.copy(isLoadingOlder = true) } }
        assertBounded("the next page") {
            compose.runOnIdle {
                val s = state.value
                state.value =
                    s.copy(isLoadingOlder = false, messages = s.messages + (2_001..2_100L).map { message(it, apart) })
            }
        }
    }

    @Test
    fun aHundredFlingsDownALongListComposeOnlyTheRowsTheyPass() {
        // #2171: QA's recipe froze after 101 flings down 1,794 rows, grouping off.
        show(rows = 1_794, apart = 3 * 3_600)
        repeat(101) { assertBounded("fling ${it + 1}", travelled = true) { fling() } }
    }

    @Test
    fun aLongListOfOneDayComposesOnlyTheRowsNearTheScreen() = checkLongList(apart = 20)

    @Test
    fun aLongListOverManyDaysComposesOnlyTheRowsNearTheScreen() = checkLongList(apart = 3 * 3_600)

    private companion object {
        /** Prefetch and the rows an animation keeps around, generously (#2171 spec: visible plus 20). */
        const val SLACK = 20
    }
}
