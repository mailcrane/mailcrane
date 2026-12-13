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
 * A long list composes only the rows near the screen (#2171): a fling composes only rows between the screen it
 * left and the one it reached, plus [NEAR] on either side; a jump to its end, a reload that moves every row by one
 * and the next page arriving each compose at most the visible rows plus [SLACK], never the whole list.
 *
 * It counts distinct rows, not how often a row's content runs (#2228): a row already composed runs again as it
 * recomposes (selection, an item animation, the lookahead pass), which is not the freeze and made the count flaky.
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
        // Its own account per row: the label lookup is the probe that names the row composed (#2228).
        accountId = id,
        fromName = "Sender $id",
        fromAddr = "sender$id@example.org",
        subject = "Subject $id",
        snippet = "",
        date = now - id * apart,
        isSeen = true,
        isFlagged = false,
        hasAttachments = false,
    )

    /**
     * The rows composed: each message row looks its account's label up as it composes, and each row has its own
     * account. [reads] counts every lookup, recompositions included, and is only printed (#2228).
     */
    private class CountingLabels : AbstractMap<Long, String>() {
        var reads = 0
        val rows = HashSet<Long>()
        override val entries: Set<Map.Entry<Long, String>> = emptySet()

        override fun get(key: Long): String? {
            reads++
            rows += key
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

    /** The ids of the message rows on screen: a row's key is its message's id. */
    private fun visibleIds() = listState.layoutInfo.visibleItemsInfo.mapNotNull { it.key as? Long }

    /**
     * The distinct rows [step] composes, checked against its bound. A scroll ([travelled]) may compose only rows from
     * [NEAR] above the first shown before it to [NEAR] past the last shown after it: ids grow down the list, so that
     * is an id range, and rows composed far from it fail with their ids. Any other step may compose the rows on
     * screen plus [SLACK].
     */
    private fun assertBounded(
        what: String,
        travelled: Boolean = false,
        step: () -> Unit,
    ) {
        val before = visibleIds()
        labels.reads = 0
        labels.rows.clear()
        step()
        compose.waitForIdle()
        compose.mainClock.advanceTimeBy(2_000)
        compose.waitForIdle()
        val composed = labels.rows.size
        if (travelled) {
            val shown = before + visibleIds()
            val window = (shown.min() - NEAR)..(shown.max() + NEAR)
            val outside = labels.rows.filterNot { it in window }.sorted()
            println("#2171 $what: $composed rows composed (${labels.reads} reads), window $window")
            if (outside.isNotEmpty()) {
                val ids = "${outside.first()}..${outside.last()}"
                overs += "$what composed ${outside.size} rows outside $window: ids $ids"
            }
        } else {
            val bound = visibleRows() + SLACK
            println("#2171 $what: $composed rows composed (${labels.reads} reads), bound $bound")
            if (composed > bound) overs += "$what composed $composed rows, more than $bound"
        }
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

        /**
         * The rows past the screen on either side a scroll may compose: the next row in its direction (1.12's
         * prefetch, #2171), one more as a fling settles, a row an animation keeps around, and a margin for a slow
         * runner's extra frame (#2228). 50 runs composed none outside 1 above and 2 below; #2171 composed hundreds.
         */
        const val NEAR = 5
    }
}
