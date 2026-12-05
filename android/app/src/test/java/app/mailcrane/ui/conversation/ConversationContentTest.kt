package app.mailcrane.ui.conversation

import android.app.Application
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.material3.Text
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeLeft
import androidx.compose.ui.test.swipeRight
import androidx.compose.ui.unit.dp
import app.mailcrane.core.MessageAddress
import app.mailcrane.core.MessageBody
import app.mailcrane.core.MessageDetail
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.core.ThreadSummary
import app.mailcrane.settings.SwipeAction
import app.mailcrane.ui.message.MessageState
import app.mailcrane.ui.messagelist.SwipeHandlers
import app.mailcrane.ui.messagelist.ThreadRow
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.time.ZonedDateTime
import java.util.Locale

@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class ConversationContentTest {
    @get:Rule
    val compose = createComposeRule()

    private fun message(
        id: Long,
        from: String,
        subject: String,
    ) = MessageSummary(
        id,
        from,
        "$from@example.net".lowercase(),
        subject,
        "Text $id",
        1_000 + id,
        true,
        false,
        false,
        priority = Priority.NORMAL,
    )

    /** #1383: a tap on a collapsed row expands it (it no longer opens the reader); a tap on its header collapses it. */
    @Test
    fun aTapOnARowExpandsItAndOnItsHeaderCollapsesIt() {
        var expanded by mutableStateOf(setOf(1L))
        compose.setContent {
            MailcraneTheme {
                ConversationContent(
                    title = "Lunch?",
                    messages = listOf(message(1, "Ana", "Lunch?"), message(2, "Bob", "Re: Lunch?")),
                    onBack = {},
                    expanded = expanded,
                    onToggle = { id -> expanded = if (id in expanded) expanded - id else expanded + id },
                    expandedBody = { Text("Body ${it.id}") },
                )
            }
        }
        compose.onNodeWithText("Body 1").assertIsDisplayed()
        // Message rows read as one sentence for screen readers, then their state.
        compose
            .onNodeWithContentDescription("Bob", substring = true)
            .assert(SemanticsMatcher.expectValue(SemanticsProperties.StateDescription, "Collapsed"))
            .assert(hasClickLabel("Expand"))
            .performClick()
        assertEquals(setOf(1L, 2L), expanded)
        compose.onNodeWithText("Body 2").assertIsDisplayed()

        val headers = compose.onAllNodesWithTag(EXPANDED_HEADER)
        headers.assertCountEquals(2)
        headers[0]
            .assert(SemanticsMatcher.expectValue(SemanticsProperties.StateDescription, "Expanded"))
            .assert(hasClickLabel("Collapse"))
            .performClick()
        assertEquals(setOf(2L), expanded)
        compose.onNodeWithText("Body 1").assertDoesNotExist()
    }

    /** #1383: a fold says how many messages it holds, and a tap shows them as collapsed rows, loading no body. */
    @Test
    fun aFoldRowShowsItsMessagesAsRowsOnATap() {
        var revealed by mutableStateOf(emptySet<Long>())
        val composed = mutableSetOf<Long>()
        val messages = (1L..6L).map { message(it, "Sender$it", "Lunch?") }
        compose.setContent {
            MailcraneTheme {
                ConversationContent(
                    title = "Lunch?",
                    messages = messages,
                    onBack = {},
                    expanded = setOf(6L),
                    revealedFolds = revealed,
                    onRevealFold = { revealed = revealed + it },
                    expandedBody = { composed += it.id },
                )
            }
        }
        compose.onNodeWithContentDescription("Sender3", substring = true).assertDoesNotExist()
        compose
            .onNodeWithText("4 earlier messages")
            .assertIsDisplayed()
            .assert(hasClickLabel("Show"))
            .performClick()
        assertEquals(setOf(2L, 3L, 4L, 5L), revealed)
        compose.onNodeWithText("4 earlier messages").assertDoesNotExist()
        // The list composes only what's on screen: scroll to each row (a small test screen doesn't hold them all).
        for (id in 2..5) {
            compose
                .onNodeWithTag(
                    "conversation",
                ).performScrollToNode(hasContentDescription("Sender$id", substring = true))
            compose.onNodeWithContentDescription("Sender$id", substring = true).assertExists()
        }
        assertEquals("only the expanded message's body", setOf(6L), composed)
    }

    /**
     * #1383: a body is composed (and so its message read from the core) only for messages expanded and on screen.
     * 24 unread messages are all expanded, yet the first screen composes only a few of them.
     */
    @Test
    fun onlyExpandedMessagesOnScreenComposeTheirBody() {
        val composed = mutableSetOf<Long>()
        val messages = (1L..24L).map { message(it, "Sender$it", "Lunch?") }
        compose.setContent {
            MailcraneTheme {
                ConversationContent(
                    title = "Lunch?",
                    messages = messages,
                    onBack = {},
                    expanded = (1L..24L).toSet(),
                    expandedBody = { m ->
                        composed += m.id
                        Box(Modifier.fillMaxWidth().height(400.dp))
                    },
                )
            }
        }
        compose.waitForIdle()
        assertTrue("the first message, on screen", 1L in composed)
        assertTrue("not all 24 at once: $composed", composed.size < 24)
        assertTrue("never the last one, off screen", 24L !in composed)
    }

    /** #1383: a plain and an HTML body render inside the conversation's lazy list (no nested scroll throws). */
    @Test
    fun anExpandedPlainAndHtmlMessageRenderInTheList() {
        val html =
            MessageBody.Html(
                html = "<p>Hello from HTML</p>",
                remoteBlocked = 0u,
                trackersRemoved = 0u,
                trackers = emptyList(),
                links = emptyList(),
                quotedHtml = null,
            )
        compose.setContent {
            MailcraneTheme {
                ConversationContent(
                    title = "Lunch?",
                    messages = listOf(message(1, "Ana", "Lunch?"), message(2, "Bob", "Re: Lunch?")),
                    onBack = {},
                    expanded = setOf(1L, 2L),
                    expandedBody = { m ->
                        val body = if (m.id == 1L) MessageBody.Plain("Hello in plain text", quoted = null) else html
                        ExpandedMessageCard(
                            state = MessageState.Ready(detail(m, body), remoteAllowed = false),
                            onRetry = {},
                        )
                    },
                )
            }
        }
        // The list composes only what's on screen: scroll to each card (a small test screen doesn't hold both).
        val list = compose.onNodeWithTag("conversation")
        list.performScrollToNode(hasTestTag("message-plain"))
        compose.onNodeWithTag("message-plain").assertExists()
        list.performScrollToNode(hasTestTag("message-html"))
        compose.onNodeWithTag("message-html").assertExists()
        list.performScrollToNode(hasText("Open message"))
        compose.onAllNodesWithTag(CARD_ACTIONS)[0].assertExists()
    }

    /** #1383: a card still loading shows a progress line in place; a failed one says why and offers Try again. */
    @Test
    fun aLoadingCardShowsProgressAndAFailedOneOffersTryAgain() {
        var retried = 0
        compose.setContent {
            MailcraneTheme {
                ConversationContent(
                    title = "Lunch?",
                    messages = listOf(message(1, "Ana", "Lunch?"), message(2, "Bob", "Re: Lunch?")),
                    onBack = {},
                    expanded = setOf(1L, 2L),
                    expandedBody = { m ->
                        val state =
                            if (m.id == 1L) MessageState.Loading else MessageState.Failed(SyncErrorKind.NETWORK)
                        ExpandedMessageCard(state = state, onRetry = { retried++ })
                    },
                )
            }
        }
        compose.onAllNodesWithTag(CARD_ACTIONS).assertCountEquals(0)
        compose.onNodeWithText("Try again").performClick()
        assertEquals(1, retried)
    }

    private fun detail(
        m: MessageSummary,
        body: MessageBody,
    ) = MessageDetail(
        priority = Priority.NORMAL,
        id = m.id,
        folderId = 7,
        from = MessageAddress(m.fromName, m.fromAddr),
        to = listOf(MessageAddress("Me", "me@example.org")),
        cc = emptyList(),
        date = m.date,
        subject = m.subject,
        isSeen = true,
        isFlagged = false,
        body = body,
        attachments = emptyList(),
    )

    /** #399: inside a conversation each message's date includes its time, not only the weekday. */
    @Test
    fun conversationRowsShowTheTime() {
        val zone = java.time.ZoneId.systemDefault()
        val today =
            ZonedDateTime
                .now(zone)
                .withHour(9)
                .withMinute(5)
                .withSecond(0)
        val sent = today.toEpochSecond()
        compose.setContent {
            MailcraneTheme {
                ConversationContent(
                    title = "Lunch?",
                    messages = listOf(message(1, "Ana", "Lunch?").copy(date = sent)),
                    onBack = {},
                )
            }
        }
        // The row's date reads as a time (9:05 or 09:05, by the 12/24-hour setting).
        compose.onNodeWithContentDescription("9:05", substring = true).assertIsDisplayed()
    }

    @Test
    fun aThreadRowNamesItsPeopleAndCount() {
        var clicked = false
        val thread = ThreadSummary(7, "Plans", listOf("Ana", "Bob"), 3u, 1u, 1_000, false, false, 70)
        compose.setContent {
            MailcraneTheme {
                ThreadRow(thread, null, ZonedDateTime.now(), Locale.UK) { clicked = true }
            }
        }
        compose.onNodeWithContentDescription("Ana, Bob", substring = true).assertIsDisplayed()
        // Read as part of the row since #392, not as a node of its own.
        compose.onNodeWithContentDescription("3 messages.", substring = true).assertIsDisplayed()
        compose.onNodeWithContentDescription("Plans", substring = true).performClick()
        assertEquals(true, clicked)
    }

    /** #552: a message inside a conversation swipes as a list row does, with the list's swipe settings. */
    @Test
    fun aMessageInAConversationSwipes() {
        val swiped = mutableListOf<Pair<Long, SwipeAction>>()
        compose.setContent {
            MailcraneTheme {
                ConversationContent(
                    title = "Lunch?",
                    messages = listOf(message(1, "Ana", "Lunch?"), message(2, "Bob", "Re: Lunch?")),
                    onBack = {},
                    swipe =
                        SwipeHandlers(
                            right = SwipeAction.FLAG,
                            left = SwipeAction.ARCHIVE,
                            onSwipe = { message, action -> swiped += message.id to action },
                        ),
                )
            }
        }
        compose.onNodeWithContentDescription("Bob", substring = true).performTouchInput { swipeLeft() }
        compose.waitForIdle()
        assertEquals(listOf(2L to SwipeAction.ARCHIVE), swiped)
    }

    /**
     * #572 QA, case 2: archiving hides the copy here at once, so the row stays swiped away (and the list drops
     * it) instead of springing back and vanishing a moment later. A flag swipe still springs back.
     */
    @Test
    fun anArchivedMessagesRowStaysSwipedAwayAndAFlaggedOneSpringsBack() {
        compose.setContent {
            MailcraneTheme {
                ConversationContent(
                    title = "Lunch?",
                    messages = listOf(message(1, "Ana", "Lunch?"), message(2, "Bob", "Re: Lunch?")),
                    onBack = {},
                    swipe = SwipeHandlers(right = SwipeAction.FLAG, left = SwipeAction.ARCHIVE),
                )
            }
        }
        val archived = compose.onNodeWithContentDescription("Bob", substring = true)
        val start = left(archived)
        compose.mainClock.autoAdvance = false
        archived.performTouchInput { swipeLeft() }
        compose.mainClock.advanceTimeBy(1_000)
        assertTrue("still swiped away after a second", left(archived) < start - 100f)

        val flagged = compose.onNodeWithContentDescription("Ana", substring = true)
        val flagStart = left(flagged)
        flagged.performTouchInput { swipeRight() }
        compose.mainClock.advanceTimeBy(1_000)
        assertEquals("a flag swipe springs back", flagStart, left(flagged), 1f)
    }

    // Where the row is, unclipped: a row swiped off the screen has a negative x.
    private fun left(row: SemanticsNodeInteraction) =
        row
            .fetchSemanticsNode()
            .positionInRoot.x

    private fun hasClickLabel(label: String) =
        SemanticsMatcher("click label $label") { it.config.getOrNull(SemanticsActions.OnClick)?.label == label }
}
