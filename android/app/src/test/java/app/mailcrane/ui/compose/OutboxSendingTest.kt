package app.mailcrane.ui.compose

import android.app.Application
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertHasClickAction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import app.mailcrane.core.OutboxEntry
import app.mailcrane.core.OutboxEntryState
import app.mailcrane.ui.messagelist.TestUndoClock
import app.mailcrane.ui.theme.MailcraneTheme
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** #1314: while a sender uploads an account's mail, the mailbox and the Outbox say which messages are going out. */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which this test doesn't need.
@Config(sdk = [35], application = Application::class)
class OutboxSendingTest {
    @get:Rule
    val compose = createComposeRule()

    private fun row(
        id: Long,
        state: OutboxEntryState,
        nextAttemptAt: Long = 0,
    ) = OutboxEntry(id, "bob@example.net", "Subject $id", state, null, 0u, nextAttemptAt, null, null, false)

    private val now = 1_000L

    private val rows =
        listOf(
            row(1, OutboxEntryState.SENDING),
            row(2, OutboxEntryState.QUEUED, nextAttemptAt = now),
            // Scheduled, or waiting out a retry: not this attempt's.
            row(3, OutboxEntryState.QUEUED, nextAttemptAt = now + 60),
            row(4, OutboxEntryState.HELD_BY_SERVER),
            row(5, OutboxEntryState.FAILED),
            row(6, OutboxEntryState.NOT_SAVED),
        )

    @Test
    fun onlyTheRowsTheRunningAttemptTakesCountAsBeingSent() {
        assertEquals(listOf(1L, 2L), rows.filter { isBeingSent(it, true, now) }.map { it.id })
        assertEquals(2, sendingCount(rows, true, now))
        // No attempt running for this account (another account's, or none): nothing is being sent, even a row
        // left SENDING by an attempt that was cut off.
        assertFalse(rows.any { isBeingSent(it, false, now) })
        assertEquals(0, sendingCount(rows, false, now))
    }

    @Test
    fun theStripCountsTheMessagesAndATapOpensTheOutbox() {
        var opened = 0
        compose.setContent { MailcraneTheme { SendingStrip(2) { opened++ } } }
        compose.onNodeWithText("Sending 2 messages…").assertIsDisplayed()
        compose
            .onNodeWithTag("outbox-sending-strip")
            .assertHasClickAction()
            .assert(SemanticsMatcher.expectValue(SemanticsProperties.LiveRegion, LiveRegionMode.Polite))
            .performClick()
        assertEquals(1, opened)
        assertTrue(
            compose
                .onNodeWithTag("outbox-sending-strip")
                .fetchSemanticsNode()
                .size.height > 0,
        )
    }

    @Test
    fun oneMessageIsSingular() {
        compose.setContent { MailcraneTheme { SendingStrip(1) {} } }
        compose.onNodeWithText("Sending 1 message…").assertIsDisplayed()
    }

    @Test
    fun theOutboxShowsABarOnTheRowsGoingOut() {
        compose.setContent {
            MailcraneTheme {
                OutboxContent(
                    entries =
                        listOf(
                            row(1, OutboxEntryState.SENDING),
                            row(2, OutboxEntryState.QUEUED),
                            row(5, OutboxEntryState.FAILED),
                        ),
                    onRetry = {},
                    onSendNow = {},
                    onEdit = {},
                    onDelete = {},
                    onBack = {},
                    sendingNow = true,
                )
            }
        }
        compose.onNodeWithTag("outbox-sending-1", useUnmergedTree = true).assertIsDisplayed()
        // Due, so the running attempt is about to take it: shown as sending, with no Edit or Delete under it.
        compose.onNodeWithTag("outbox-sending-2", useUnmergedTree = true).assertIsDisplayed()
        assertEquals(
            0,
            compose.onAllNodesWithTag("outbox-sending-5", useUnmergedTree = true).fetchSemanticsNodes().size,
        )
        assertEquals(1, compose.onAllNodesWithText("Delete").fetchSemanticsNodes().size)
        // The bar says "Sending…" for TalkBack, once per row.
        assertEquals(2, compose.onAllNodesWithContentDescription("Sending…").fetchSemanticsNodes().size)
        assertEquals(0, compose.onAllNodesWithText("Sending…").fetchSemanticsNodes().size)
    }

    @Test
    fun aRowLeftSendingWithNoAttemptRunningHasNoBar() {
        compose.setContent {
            MailcraneTheme {
                OutboxContent(listOf(row(1, OutboxEntryState.SENDING)), {}, {}, {}, {}, {}, sendingNow = false)
            }
        }
        assertEquals(
            0,
            compose.onAllNodesWithTag("outbox-sending-1", useUnmergedTree = true).fetchSemanticsNodes().size,
        )
    }

    // The core picks an attempt's due messages once, at its start, so a row that falls due mid-attempt isn't this
    // attempt's: the time stays the attempt's start until the attempt ends (#1314 review).
    @Test
    fun theClockIsReadWhenAnAttemptStartsAndKeptUntilItEnds() {
        var ticking by mutableStateOf(true)
        var other by mutableIntStateOf(0)
        val seen = mutableListOf<Long>()
        compose.setContent {
            other.let { seen += nowSeconds(ticking) }
        }
        compose.waitForIdle()
        val start = seen.last()
        Thread.sleep(1_100)
        other++
        compose.waitForIdle()
        assertEquals(start, seen.last())
        ticking = false
        compose.waitForIdle()
        ticking = true
        compose.waitForIdle()
        assertTrue(seen.last() > start)
    }
}

/** The view model follows the senders' running accounts for its own account only. */
@OptIn(ExperimentalCoroutinesApi::class)
class OutboxViewModelSendingTest {
    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    @Test
    fun sendingNowFollowsTheAccountsOwnAttempt() {
        val running = MutableStateFlow(setOf(1L))
        val vm = OutboxViewModel(FakeOutboxCore(), emptyFlow(), 1, TestUndoClock(1_000), running)
        assertTrue(vm.sendingNow.value)
        running.value = setOf(2L)
        assertFalse(vm.sendingNow.value)
        running.value = setOf(1L, 2L)
        assertTrue(vm.sendingNow.value)
        running.value = emptySet()
        assertFalse(vm.sendingNow.value)
    }
}
