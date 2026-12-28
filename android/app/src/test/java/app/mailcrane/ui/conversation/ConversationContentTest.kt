package app.mailcrane.ui.conversation

import android.app.Application
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.material3.Text
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertHasNoClickAction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.down
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.moveBy
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToIndex
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeLeft
import androidx.compose.ui.test.swipeRight
import androidx.compose.ui.test.up
import androidx.compose.ui.unit.dp
import app.mailcrane.core.MessageAddress
import app.mailcrane.core.MessageBody
import app.mailcrane.core.MessageDetail
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.core.ThreadSummary
import app.mailcrane.settings.SwipeAction
import app.mailcrane.ui.message.LaidOut
import app.mailcrane.ui.message.MessageState
import app.mailcrane.ui.message.MessageWebView
import app.mailcrane.ui.messagelist.SwipeHandlers
import app.mailcrane.ui.messagelist.ThreadRow
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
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

    /**
     * #1870: a held expanded message, held by a button as by a swipe, shows nothing of itself, header and body,
     * and comes back whole when it is let go.
     */
    @Test
    fun aHeldExpandedMessageHidesItsHeaderAndBodyUntilItIsLetGo() {
        var held by mutableStateOf(emptySet<Long>())
        compose.setContent {
            MailcraneTheme {
                ConversationContent(
                    title = "Lunch?",
                    messages = listOf(message(1, "Ana", "Lunch?"), message(2, "Bob", "Re: Lunch?")),
                    onBack = {},
                    expanded = setOf(1L),
                    onToggle = {},
                    expandedBody = { Text("Body ${it.id}", Modifier.testTag("body-${it.id}")) },
                    held = held,
                )
            }
        }
        compose.onNodeWithTag("body-1").assertIsDisplayed()
        held = setOf(1L)
        compose.waitForIdle()
        // Gone from the semantics tree, so TalkBack can't reach its buttons either.
        compose.onNodeWithTag("body-1").assertDoesNotExist()
        // The header goes too: a button's Archive or Delete never swiped it, so nothing else would keep it away.
        compose.onAllNodesWithTag(EXPANDED_HEADER).assertCountEquals(0)
        // The collapsed row is unaffected.
        compose.onNodeWithContentDescription("Bob", substring = true).assertIsDisplayed()
        held = emptySet()
        compose.waitForIdle()
        compose.onNodeWithTag("body-1").assertIsDisplayed()
        compose.onNodeWithText("Body 1").assertIsDisplayed()
        compose.onAllNodesWithTag(EXPANDED_HEADER).assertCountEquals(1)
    }

    /** #1870: what the user opened in a card (loaded images, details, the quote) is still there after a hold. */
    @Test
    fun aHeldCardKeepsWhatTheUserOpenedInItWhenItIsLetGo() {
        var held by mutableStateOf(emptySet<Long>())
        compose.setContent {
            MailcraneTheme {
                ConversationContent(
                    title = "Lunch?",
                    messages = listOf(message(1, "Ana", "Lunch?"), message(2, "Bob", "Re: Lunch?")),
                    onBack = {},
                    expanded = setOf(1L),
                    onToggle = {},
                    expandedBody = {
                        var imagesLoaded by rememberSaveable { mutableStateOf(false) }
                        Text(
                            if (imagesLoaded) "Images loaded" else "Images blocked",
                            Modifier.testTag("body-${it.id}").clickable { imagesLoaded = true },
                        )
                    },
                    held = held,
                )
            }
        }
        compose.onNodeWithTag("body-1").performClick()
        compose.onNodeWithText("Images loaded").assertIsDisplayed()
        held = setOf(1L)
        compose.waitForIdle()
        compose.onNodeWithTag("body-1").assertDoesNotExist()
        held = emptySet()
        compose.waitForIdle()
        compose.onNodeWithText("Images loaded").assertIsDisplayed()
    }

    /** #1870: holding a collapsed message leaves an expanded one's body alone. */
    @Test
    fun aHeldCollapsedMessageLeavesAnotherBodyAlone() {
        compose.setContent {
            MailcraneTheme {
                ConversationContent(
                    title = "Lunch?",
                    messages = listOf(message(1, "Ana", "Lunch?"), message(2, "Bob", "Re: Lunch?")),
                    onBack = {},
                    expanded = setOf(1L),
                    onToggle = {},
                    expandedBody = { Text("Body ${it.id}", Modifier.testTag("body-${it.id}")) },
                    held = setOf(2L),
                )
            }
        }
        compose.onNodeWithTag("body-1").assertIsDisplayed()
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

    /**
     * #1383 review (9): a card whose message moved or went says so and offers "Open message", which lets the reader
     * say where it went and offer Go to, besides Try again (#962 review).
     */
    @Test
    fun aGoneCardOffersToOpenTheMessage() {
        var opened = 0
        compose.setContent {
            MailcraneTheme {
                ConversationContent(
                    title = "Lunch?",
                    messages = listOf(message(1, "Ana", "Lunch?")),
                    onBack = {},
                    expanded = setOf(1L),
                    expandedBody = {
                        ExpandedMessageCard(
                            state = MessageState.Failed(SyncErrorKind.MESSAGE_MOVED),
                            onRetry = {},
                            actions = CardActions(onOpenGone = { opened++ }),
                        )
                    },
                )
            }
        }
        compose.onNodeWithText("Try again").assertExists()
        compose.onNodeWithText("Open message").performClick()
        assertEquals(1, opened)
    }

    /**
     * #1383 review (6): a card counts as seen only once enough of it is on screen. A long second message whose header
     * alone peeks in below the first isn't, so it's neither read nor marked read; scrolled to, it is.
     */
    @Test
    fun aCardCountsAsShownOnlyOnceEnoughOfItIsOnScreen() {
        val shown = mutableMapOf<Long, Boolean>()
        compose.setContent {
            MailcraneTheme {
                ConversationContent(
                    title = "Lunch?",
                    messages = listOf(message(1, "Ana", "Lunch?"), message(2, "Bob", "Re: Lunch?")),
                    onBack = {},
                    expanded = setOf(1L, 2L),
                    expandedBody = { m ->
                        shown[m.id] = this.shown
                        Box(Modifier.fillMaxWidth().height(if (m.id == 1L) 300.dp else 2_000.dp))
                    },
                )
            }
        }
        compose.waitForIdle()
        assertEquals(true, shown[1L])
        assertEquals("only its header peeks in", false, shown[2L])
        compose.onNodeWithTag("conversation").performScrollToIndex(1)
        compose.waitForIdle()
        assertEquals(true, shown[2L])
    }

    /**
     * #2220: a card whose header starts below the middle of the screen loads at once, with no scroll, though it
     * doesn't count as seen yet; a card below the screen neither loads nor shows. Without the fix the second card
     * showed its progress line until scrolled.
     */
    @Test
    fun aCardWhoseHeaderAloneShowsLoadsButIsNotSeen() {
        val shown = mutableMapOf<Long, Boolean>()
        val visible = mutableMapOf<Long, Boolean>()
        compose.setContent {
            MailcraneTheme {
                ConversationContent(
                    title = "Lunch?",
                    messages =
                        listOf(
                            message(1, "Ana", "Lunch?"),
                            message(2, "Bob", "Re: Lunch?"),
                            message(3, "Cy", "Re: Lunch?"),
                        ),
                    onBack = {},
                    expanded = setOf(1L, 2L, 3L),
                    expandedBody = { m ->
                        shown[m.id] = this.shown
                        visible[m.id] = this.visible
                        LoadWhenVisible(shown = this.shown, visible = this.visible) {
                            Box(
                                Modifier
                                    .fillMaxWidth()
                                    .height(if (m.id == 1L) 250.dp else 2_000.dp)
                                    .testTag("body-${m.id}"),
                            )
                        }
                    },
                )
            }
        }
        compose.waitForIdle()
        // Where the second card's header is comes from the layout, not from the code under test.
        val list = compose.onNodeWithTag("conversation").fetchSemanticsNode().boundsInRoot
        val header = compose.onNodeWithText("Bob").fetchSemanticsNode().boundsInRoot
        assertTrue("below the middle: $header in $list", header.top > list.center.y && header.top < list.bottom)
        assertEquals("its header shows", true, visible[2L])
        assertEquals("but it isn't seen yet", false, shown[2L])
        compose.onNodeWithTag("body-2").assertExists()
        assertTrue("the third, below the screen: $visible", visible[3L] != true)
        compose.onNodeWithTag("body-3").assertDoesNotExist()
    }

    /**
     * #2225 QA (row 1): while the first card's page has no height yet, the second card sits wholly on screen, but it
     * only seems to: it doesn't count as seen (so a trusted sender's images stay held) until the first is laid out.
     * Without the fix the second counted as seen at once and fetched its images at open. Nor does the first itself
     * (#2225 review): before its page is drawn it's only its header, which fits on screen. Without that fix it counted
     * as seen at once, its images released and its read started while only its header showed.
     */
    @Test
    fun noCardAtOrBelowOneStillBeingLaidOutCountsAsShown() {
        val shown = mutableMapOf<Long, Boolean>()
        var firstLaidOut by mutableStateOf(LaidOut.PENDING)
        threeCards(shown) { firstLaidOut }
        val list = compose.onNodeWithTag("conversation").fetchSemanticsNode().boundsInRoot
        val bob = compose.onNodeWithText("Bob").fetchSemanticsNode().boundsInRoot
        assertTrue("the second card is on screen: $bob in $list", bob.bottom < list.center.y)
        assertEquals("the first, its page not drawn yet: only its header", false, shown[1L])
        assertEquals("the second, only seemingly on screen", false, shown[2L])

        firstLaidOut = LaidOut.DONE
        compose.waitForIdle()
        assertEquals(true, shown[1L])
        assertEquals("laid out above it: seen", true, shown[2L])
        assertEquals("only its header peeks in", false, shown[3L])
    }

    /**
     * #2225 self-review: a card already seen that loads its page again (its images released once seen, or its quote
     * opened) stays seen, so its read doesn't restart, and so does a card below it already seen: its "after 2 seconds"
     * read mustn't start again either. Without the fix the second dropped out of view as the first reloaded.
     */
    @Test
    fun aSeenCardLoadingAgainStaysShown() {
        val shown = mutableMapOf<Long, Boolean>()
        var firstLaidOut by mutableStateOf(LaidOut.DONE)
        threeCards(shown) { firstLaidOut }
        assertEquals(true, shown[1L])
        assertEquals(true, shown[2L])

        firstLaidOut = LaidOut.PENDING
        compose.waitForIdle()
        assertEquals("seen before its reload", true, shown[1L])
        assertEquals("below a card being laid out again, but seen before", true, shown[2L])
        assertEquals("only its header peeks in", false, shown[3L])

        firstLaidOut = LaidOut.DONE
        compose.waitForIdle()
        assertEquals(true, shown[1L])
        assertEquals(true, shown[2L])

        // #2272 (criterion 5): its reload then not drawn in time, it still stays seen while on screen enough.
        firstLaidOut = LaidOut.TIMED_OUT
        compose.waitForIdle()
        assertEquals("seen before it timed out", true, shown[1L])
        assertEquals(true, shown[2L])
    }

    /**
     * #2272: a card whose page isn't drawn in time no longer holds the cards below it, which count as seen as usual,
     * but isn't seen itself at its header's height, so a trusted sender's images stay held and it isn't marked read.
     * Without the fix it counted as seen after the wait. Once it has its height (drawn late, or its text laid out),
     * it's seen with no restart.
     */
    @Test
    fun aCardTimedOutIsNotSeenButTheCardsBelowItAre() {
        val shown = mutableMapOf<Long, Boolean>()
        var firstLaidOut by mutableStateOf(LaidOut.PENDING)
        threeCards(shown) { firstLaidOut }
        assertEquals(false, shown[1L])
        assertEquals(false, shown[2L])

        firstLaidOut = LaidOut.TIMED_OUT
        compose.waitForIdle()
        assertEquals("timed out, only its header", false, shown[1L])
        assertEquals("no longer held by the one above", true, shown[2L])
        assertEquals("only its header peeks in", false, shown[3L])

        firstLaidOut = LaidOut.DONE
        compose.waitForIdle()
        assertEquals("its height at last", true, shown[1L])
        assertEquals(true, shown[2L])
    }

    /** Three expanded cards, the first [firstLaidOut] or not, the last too tall to fit; [shown] as each was told. */
    private fun threeCards(
        shown: MutableMap<Long, Boolean>,
        firstLaidOut: () -> LaidOut,
    ) {
        compose.setContent {
            MailcraneTheme {
                ConversationContent(
                    title = "Lunch?",
                    messages =
                        listOf(
                            message(1, "Ana", "Lunch?"),
                            message(2, "Bob", "Re: Lunch?"),
                            message(3, "Cy", "Re: Lunch?"),
                        ),
                    onBack = {},
                    expanded = setOf(1L, 2L, 3L),
                    expandedBody = { m ->
                        shown[m.id] = this.shown
                        val laidOut = if (m.id == 1L) firstLaidOut() else LaidOut.DONE
                        val report = onLaidOut
                        SideEffect { report(laidOut) }
                        Box(Modifier.fillMaxWidth().height(if (m.id == 3L) 2_000.dp else 50.dp))
                    },
                )
            }
        }
        compose.waitForIdle()
    }

    /**
     * #2225 QA: a loading card isn't laid out; one with a plain-text body is at once. A failed one is timed out
     * (#2311): the cards below it count, but it has no body to be seen. Without the fix it was laid out.
     */
    @Test
    fun aCardSaysWhetherItIsLaidOut() {
        var state: MessageState by mutableStateOf(MessageState.Loading)
        var laidOut: LaidOut? = null
        compose.setContent {
            MailcraneTheme { ExpandedMessageCard(state = state, onRetry = {}, onLaidOut = { laidOut = it }) }
        }
        compose.waitForIdle()
        assertEquals("loading", LaidOut.PENDING, laidOut)
        val plain = MessageBody.Plain("Hi", quoted = null)
        state = MessageState.Ready(detail(message(1, "Ana", "Lunch?"), plain), remoteAllowed = false)
        compose.waitForIdle()
        assertEquals("plain text", LaidOut.DONE, laidOut)
        state = MessageState.Loading
        compose.waitForIdle()
        state = MessageState.Failed(SyncErrorKind.NETWORK)
        compose.waitForIdle()
        assertEquals("failed", LaidOut.TIMED_OUT, laidOut)
    }

    /**
     * #2225 review: a card stuck loading (a slow body download) holds the cards below it only so long, or they'd never
     * be marked read nor load their images. Without the fix it stayed not laid out for as long as it loaded. It's
     * timed out then, not laid out (#2272): it has no body to be seen.
     */
    @Test
    fun aCardLoadingTooLongIsTimedOut() {
        var state: MessageState by mutableStateOf(MessageState.Loading)
        var laidOut: LaidOut? = null
        compose.setContent {
            MailcraneTheme { ExpandedMessageCard(state = state, onRetry = {}, onLaidOut = { laidOut = it }) }
        }
        compose.waitForIdle()
        assertEquals("loading", LaidOut.PENDING, laidOut)
        compose.mainClock.advanceTimeBy(MessageWebView.DRAW_MAX_MS - 100)
        compose.waitForIdle()
        assertEquals("loading, not yet too long", LaidOut.PENDING, laidOut)
        compose.mainClock.advanceTimeBy(200)
        compose.waitForIdle()
        assertEquals("loading too long", LaidOut.TIMED_OUT, laidOut)

        // Loading again (Try again) starts the wait again.
        state = MessageState.Failed(SyncErrorKind.NETWORK)
        compose.waitForIdle()
        state = MessageState.Loading
        compose.waitForIdle()
        assertEquals("loading again", LaidOut.PENDING, laidOut)
        compose.mainClock.advanceTimeBy(MessageWebView.DRAW_MAX_MS + 100)
        compose.waitForIdle()
        assertEquals(LaidOut.TIMED_OUT, laidOut)

        // Its body downloaded at last: laid out.
        val plain = MessageBody.Plain("Hi", quoted = null)
        state = MessageState.Ready(detail(message(1, "Ana", "Lunch?"), plain), remoteAllowed = false)
        compose.waitForIdle()
        assertEquals(LaidOut.DONE, laidOut)
    }

    /**
     * #2220 review: a card loaded while only its header showed, then left (which closes its inline images and
     * decrypted copy), reads again when it comes back shown enough. Its view model's first `onShown` only notes the
     * card was shown, so it's made on the first visit, peek or not. Without the fix the peek never made it, so the
     * return used it up and nothing was read again: `cid:` images stayed refused.
     */
    @Test
    fun aCardFirstLoadedOnAPeekReadsAgainWhenItComesBack() {
        // As MessageViewModel.onShown: the first call only notes it, each later one reads again.
        var firstShowDone = false
        var readsAgain = 0
        val cardsOn = mutableSetOf<Long>()
        var present by mutableStateOf(true)
        var shown by mutableStateOf(false)
        compose.setContent {
            if (present) {
                ReadAgainWhenBack(
                    key = 1L,
                    shown = shown,
                    firstShowDone = { firstShowDone },
                    cardOn = { cardsOn.add(1L) },
                    onShown = { if (firstShowDone) readsAgain++ else firstShowDone = true },
                    onLeft = { cardsOn -= 1L },
                )
            }
        }
        compose.waitForIdle()
        assertTrue("the peek's first visit is the first onShown", firstShowDone)
        assertEquals("the first visit reads nothing again", 0, readsAgain)

        present = false
        compose.waitForIdle()
        present = true
        compose.waitForIdle()
        assertEquals("back, but only its header shows", 0, readsAgain)
        shown = true
        compose.waitForIdle()
        assertEquals("back and shown enough: read again", 1, readsAgain)
        shown = false
        compose.waitForIdle()
        shown = true
        compose.waitForIdle()
        assertEquals("once per visit", 1, readsAgain)
    }

    /** #2220 review: a card shown enough on its first visit reads nothing again then, as before. */
    @Test
    fun aCardShownOnItsFirstVisitDoesNotReadAgain() {
        var firstShowDone = false
        var readsAgain = 0
        compose.setContent {
            ReadAgainWhenBack(
                key = 1L,
                shown = true,
                firstShowDone = { firstShowDone },
                cardOn = { true },
                onShown = { if (firstShowDone) readsAgain++ else firstShowDone = true },
                onLeft = {},
            )
        }
        compose.waitForIdle()
        assertTrue(firstShowDone)
        assertEquals(0, readsAgain)
    }

    /** #2220: any part of an item on screen counts; one at the bottom edge, or prefetched beyond either edge, doesn't. */
    @Test
    fun partlyOnScreenNeedsOnePixelInside() {
        // A viewport of 1,000 pixels.
        fun on(
            offset: Int,
            size: Int = 100,
        ) = partlyOnScreen(offset, size, viewportStart = 0, viewportEnd = 1_000)
        assertFalse("at the bottom edge", on(1_000))
        assertTrue("one pixel in", on(999))
        assertTrue("under the top bar", on(-50))
        assertFalse("above the screen", on(-100))
        assertTrue("taller than the screen", on(-500, size = 5_000))
    }

    /** #1383 review (6): half an item, or half the screen for an item taller than it, counts as on screen. */
    @Test
    fun shownEnoughNeedsHalfTheItemOrHalfTheScreen() {
        assertTrue("all of it", shownEnough(offset = 0, size = 100, viewportStart = 0, viewportEnd = 1_000))
        assertTrue("half of it", shownEnough(offset = 950, size = 100, viewportStart = 0, viewportEnd = 1_000))
        assertFalse(shownEnough(offset = 960, size = 100, viewportStart = 0, viewportEnd = 1_000))
        assertFalse("prefetched below", shownEnough(offset = 1_000, size = 100, viewportStart = 0, viewportEnd = 1_000))
        assertTrue("half the screen", shownEnough(offset = 500, size = 5_000, viewportStart = 0, viewportEnd = 1_000))
        assertFalse(shownEnough(offset = 600, size = 5_000, viewportStart = 0, viewportEnd = 1_000))
        assertTrue("half off the top", shownEnough(offset = -50, size = 100, viewportStart = 0, viewportEnd = 1_000))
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

    /**
     * #1870 QA: a swipe to Archive hides the expanded message's body from the release, while the header still
     * slides, as the Archive button's hold does; it no longer waits for the swipe to settle. A swipe that keeps
     * the row (Flag) leaves it, and so does one dragged back.
     */
    @Test
    fun aSwipeToArchiveHidesTheExpandedBodyAtOnceAndAFlagSwipeLeavesIt() {
        compose.setContent {
            MailcraneTheme {
                ConversationContent(
                    title = "Lunch?",
                    messages = listOf(message(1, "Ana", "Lunch?"), message(2, "Bob", "Re: Lunch?")),
                    onBack = {},
                    expanded = setOf(1L),
                    onToggle = {},
                    expandedBody = { Text("Body ${it.id}", Modifier.testTag("body-${it.id}")) },
                    swipe = SwipeHandlers(right = SwipeAction.FLAG, left = SwipeAction.ARCHIVE),
                )
            }
        }
        compose.onNodeWithTag("body-1").assertIsDisplayed()
        compose.mainClock.autoAdvance = false
        compose.onNodeWithTag(EXPANDED_HEADER).performTouchInput { swipeRight() }
        compose.mainClock.advanceTimeBy(100)
        compose.onNodeWithTag("body-1").assertIsDisplayed()
        compose.mainClock.advanceTimeBy(2_000)
        compose.onNodeWithTag(EXPANDED_HEADER).performTouchInput { swipeLeft() }
        // Released and still sliding: nothing has settled yet, so no hold has run.
        compose.mainClock.advanceTimeBy(50)
        compose.onNodeWithTag("body-1").assertDoesNotExist()
    }

    /** #1870 review: the body stays while the finger is down past the threshold, and goes at the release. */
    @Test
    fun theBodyStaysWhileTheFingerIsDownPastTheThresholdAndGoesAtTheRelease() {
        compose.setContent {
            MailcraneTheme {
                ConversationContent(
                    title = "Lunch?",
                    messages = listOf(message(1, "Ana", "Lunch?"), message(2, "Bob", "Re: Lunch?")),
                    onBack = {},
                    expanded = setOf(1L),
                    onToggle = {},
                    expandedBody = { Text("Body ${it.id}", Modifier.testTag("body-${it.id}")) },
                    swipe = SwipeHandlers(right = SwipeAction.FLAG, left = SwipeAction.ARCHIVE),
                )
            }
        }
        compose.mainClock.autoAdvance = false
        compose.onNodeWithTag(EXPANDED_HEADER).performTouchInput {
            down(center)
            moveBy(Offset(-width * 0.9f, 0f))
        }
        compose.mainClock.advanceTimeBy(100)
        compose.onNodeWithTag("body-1").assertIsDisplayed()
        compose.onNodeWithTag(EXPANDED_HEADER).performTouchInput { up() }
        compose.mainClock.advanceTimeBy(50)
        compose.onNodeWithTag("body-1").assertDoesNotExist()
    }

    /**
     * #1870 review: a swipe's release leaves the card's own laid-out state alone, so a body still PENDING (its page
     * not drawn) isn't counted as seen by its header alone: that would mark it read and release remote images.
     */
    @Test
    fun aSwipesReleaseNeverCountsAHeaderOnlyCardAsSeen() {
        val shown = mutableMapOf<Long, Boolean>()
        compose.setContent {
            MailcraneTheme {
                ConversationContent(
                    title = "Lunch?",
                    messages = listOf(message(1, "Ana", "Lunch?"), message(2, "Bob", "Re: Lunch?")),
                    onBack = {},
                    expanded = setOf(1L),
                    onToggle = {},
                    expandedBody = { m ->
                        val scope = this
                        shown[m.id] = scope.shown
                        LaunchedEffect(Unit) { scope.onLaidOut(LaidOut.PENDING) }
                        Box(Modifier.fillMaxWidth().height(600.dp).testTag("body-${m.id}"))
                    },
                    swipe = SwipeHandlers(right = SwipeAction.FLAG, left = SwipeAction.ARCHIVE),
                )
            }
        }
        compose.waitForIdle()
        assertEquals("its page isn't drawn: not seen", false, shown[1L])
        compose.mainClock.autoAdvance = false
        compose.onNodeWithTag(EXPANDED_HEADER).performTouchInput { swipeLeft() }
        compose.mainClock.advanceTimeBy(50)
        assertEquals("released: still not seen", false, shown[1L])
        compose.mainClock.advanceTimeBy(2_000)
        assertEquals("settled: still not seen", false, shown[1L])
    }

    /**
     * #2905: the core reads at most the newest 500 messages of a conversation, with up to 250 older unread ones
     * (#2905 review). A read of 500 to 749 says older read ones are left out, in one line from the string resource;
     * one of 750 says unread ones may be too; 499 says nothing. The bounds are written as numbers here.
     */
    @Test
    fun aRowAboveTheOldestShownSaysHowManyAreLeftOut() {
        // What the core said the read left out (#2935): none for a conversation of exactly 500.
        var older by mutableStateOf(OlderMessages())
        var taps = 0
        compose.setContent {
            MailcraneTheme {
                ConversationContent(
                    title = "Flood",
                    messages = (1L..500L).map { message(it, "Ana", "Re: Flood") },
                    onBack = {},
                    expanded = setOf(500L),
                    expandedBody = { Text("Body ${it.id}") },
                    older = older,
                    onShowOlder = { taps++ },
                )
            }
        }
        compose.onAllNodesWithTag(OLDER_ROW).assertCountEquals(0)

        // 501: one left out, and the newest is still the one opened (#2931).
        older = OlderMessages(leftOut = 1)
        compose.waitForIdle()
        compose.onNodeWithText("Body 500").assertIsDisplayed()
        compose.onNodeWithTag("conversation").performScrollToIndex(0)
        compose.onNodeWithTag(OLDER_ROW).assertIsDisplayed()
        compose.onNodeWithText("Show 1 older message").assertIsDisplayed()
        compose.onNode(hasClickLabel("Show older messages")).performClick()
        assertEquals(1, taps)

        older = OlderMessages(leftOut = 700, pages = 1)
        compose.waitForIdle()
        compose.onNodeWithText("Show 700 older messages").assertIsDisplayed()

        // Reading: no second tap while a page is on its way.
        older = OlderMessages(leftOut = 700, pages = 1, loading = true)
        compose.waitForIdle()
        compose.onNodeWithTag(OLDER_ROW).assertHasNoClickAction()

        older = OlderMessages(leftOut = 700, pages = 1, failed = true)
        compose.waitForIdle()
        compose.onNodeWithText("Couldn’t load older messages. Tap to try again.").performClick()
        assertEquals(2, taps)

        // At the ceiling the row only says how many aren't shown.
        older = OlderMessages(leftOut = 9_250, pages = CONVERSATION_MAX_PAGES)
        compose.waitForIdle()
        compose.onNodeWithText("9250 older messages aren’t shown here").assertIsDisplayed()
        compose.onNodeWithTag(OLDER_ROW).assertHasNoClickAction()

        // All paged in: the row goes.
        older = OlderMessages(leftOut = 0, pages = 3)
        compose.waitForIdle()
        compose.onAllNodesWithTag(OLDER_ROW).assertCountEquals(0)
    }

    // Where the row is, unclipped: a row swiped off the screen has a negative x.
    private fun left(row: SemanticsNodeInteraction) =
        row
            .fetchSemanticsNode()
            .positionInRoot.x

    private fun hasClickLabel(label: String) =
        SemanticsMatcher("click label $label") { it.config.getOrNull(SemanticsActions.OnClick)?.label == label }
}
