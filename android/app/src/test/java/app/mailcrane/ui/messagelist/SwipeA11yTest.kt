package app.mailcrane.ui.messagelist

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.material3.SnackbarHostState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsNode
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeLeft
import app.mailcrane.R
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.core.ThreadSummary
import app.mailcrane.settings.SwipeAction
import app.mailcrane.ui.conversation.ConversationContent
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

/**
 * A row's swipe actions are in TalkBack's actions menu (#1459): on the node TalkBack focuses, the one with
 * the row's click action and description, not on the swipe wrapper around it, which TalkBack never focuses.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class SwipeA11yTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val now = ZonedDateTime.now().toEpochSecond()

    private fun message(
        id: Long,
        seen: Boolean = true,
    ) = MessageSummary(
        priority = Priority.NORMAL,
        id = id,
        fromName = "Sender $id",
        fromAddr = "sender$id@example.org",
        subject = "Subject $id",
        snippet = "",
        date = now - id,
        isSeen = seen,
        isFlagged = false,
        hasAttachments = false,
    )

    private var state by mutableStateOf(
        MessageListState(messages = listOf(message(1), message(2), message(3, seen = false)), isLoading = false),
    )
    private val swiped = mutableListOf<Pair<Long, SwipeAction>>()
    private val threadSwipes = mutableListOf<Pair<Long, SwipeAction>>()

    private fun handlers(
        right: SwipeAction,
        left: SwipeAction,
    ) = SwipeHandlers(
        right = right,
        left = left,
        onSwipe = { message, action -> swiped += message.id to action },
        onSwipeThread = { thread, action -> threadSwipes += thread.threadId to action },
    )

    private fun showList(
        right: SwipeAction = SwipeAction.ARCHIVE,
        left: SwipeAction = SwipeAction.READ_UNREAD,
    ) {
        compose.setContent {
            MailcraneTheme {
                MessageListContent(
                    state = state,
                    title = "Inbox",
                    snackbar = SnackbarHostState(),
                    onRefresh = {},
                    onLoadMore = {},
                    swipe = handlers(right, left),
                )
            }
        }
        compose.waitForIdle()
    }

    private fun string(id: Int) = compose.activity.getString(id)

    /** The node TalkBack focuses for the row described with [text]: the merged node with its click. */
    private fun focused(text: String): SemanticsNode =
        compose
            .onNode(hasClickAction() and hasContentDescription(text, substring = true))
            .fetchSemanticsNode()

    private fun labels(node: SemanticsNode): List<String> =
        node.config.getOrElse(SemanticsActions.CustomActions) { emptyList() }.map { it.label }

    private fun run(
        node: SemanticsNode,
        label: String,
    ) {
        compose.runOnIdle {
            assertTrue(
                label,
                node.config[SemanticsActions.CustomActions]
                    .single { it.label == label }
                    .action(),
            )
        }
        compose.waitForIdle()
    }

    /** No node without a click holds custom actions, so nothing is listed twice or out of TalkBack's reach. */
    private fun assertActionsOnlyOnClickableNodes(expected: Int) {
        val holders =
            compose
                .onAllNodes(SemanticsMatcher.keyIsDefined(SemanticsActions.CustomActions), useUnmergedTree = true)
                .fetchSemanticsNodes()
        assertEquals(expected, holders.size)
        for (node in holders) {
            assertTrue("${node.config}", SemanticsActions.OnClick in node.config)
        }
    }

    @Test
    fun aListRowOffersItsSwipesOnTheNodeTalkBackFocuses() {
        showList()
        val read = focused("Sender 2")
        assertEquals(listOf(string(R.string.message_archive), string(R.string.message_mark_unread)), labels(read))
        val unread = focused("Sender 3")
        assertEquals(listOf(string(R.string.message_archive), string(R.string.message_mark_read)), labels(unread))
        assertActionsOnlyOnClickableNodes(expected = 3)

        run(read, string(R.string.message_archive))
        assertEquals(listOf(2L to SwipeAction.ARCHIVE), swiped)
    }

    @Test
    fun aRowSwipedAwayOffersNoActionsUntilItIsBack() {
        // #1459 review: a row swiped away to delete waits for the list to drop it; touch can't swipe it
        // again, and TalkBack can't run its actions again either.
        showList(right = SwipeAction.ARCHIVE, left = SwipeAction.DELETE)
        val before = focused("Sender 2")
        compose.mainClock.autoAdvance = false
        compose.onNodeWithText("Subject 2", useUnmergedTree = true).performTouchInput { swipeLeft() }
        compose.mainClock.advanceTimeBy(1_000)
        assertEquals(listOf(2L to SwipeAction.DELETE), swiped)
        assertEquals("none while it is away", emptyList<String>(), labels(focused("Sender 2")))
        compose.runOnIdle {
            val stale =
                before.config[SemanticsActions.CustomActions].single {
                    it.label ==
                        string(R.string.message_delete)
                }
            assertFalse("an action held from before doesn't run", stale.action())
        }
        assertEquals(listOf(2L to SwipeAction.DELETE), swiped)

        // The list kept it (the delete failed): back in place, with its actions.
        compose.mainClock.advanceTimeBy(SWIPE_REMOVE_TIMEOUT_MS + 1_000)
        assertEquals(
            listOf(string(R.string.message_archive), string(R.string.message_delete)),
            labels(focused("Sender 2")),
        )
    }

    @Test
    fun moveRunsTheSameHandler() {
        showList(right = SwipeAction.MOVE, left = SwipeAction.FLAG)
        val row = focused("Sender 1")
        assertEquals(listOf(string(R.string.message_move), string(R.string.message_flag)), labels(row))
        run(row, string(R.string.message_move))
        assertEquals(listOf(1L to SwipeAction.MOVE), swiped)
    }

    @Test
    fun theSameActionBothWaysIsOfferedOnce() {
        showList(right = SwipeAction.ARCHIVE, left = SwipeAction.ARCHIVE)
        assertEquals(listOf(string(R.string.message_archive)), labels(focused("Sender 1")))
    }

    @Test
    fun aNoneSwipeIsNotOffered() {
        showList(right = SwipeAction.NONE, left = SwipeAction.ARCHIVE)
        assertEquals(listOf(string(R.string.message_archive)), labels(focused("Sender 1")))
    }

    @Test
    fun noSwipesMeansNoActions() {
        showList(right = SwipeAction.NONE, left = SwipeAction.NONE)
        assertFalse(SemanticsActions.CustomActions in focused("Sender 1").config)
        assertActionsOnlyOnClickableNodes(expected = 0)
    }

    @Test
    fun whileSelectingOnlySelectToHereIsOffered() {
        state = state.copy(selectedMessages = setOf(1L))
        showList()
        assertEquals(listOf(string(R.string.message_select_to_here)), labels(focused("Sender 2")))
    }

    @Test
    fun theLabelFollowsTheMessage() {
        showList()
        assertEquals(string(R.string.message_mark_read), labels(focused("Sender 3"))[1])
        state = state.copy(messages = listOf(message(1), message(2), message(3, seen = true)))
        compose.waitForIdle()
        assertEquals(string(R.string.message_mark_unread), labels(focused("Sender 3"))[1])
    }

    @Test
    fun aConversationRowOffersItsOwnActions() {
        state =
            state.copy(
                grouped = true,
                threads =
                    listOf(
                        ThreadSummary(
                            threadId = 9,
                            subject = "Conversation 9",
                            participants = listOf("Ana", "Bob"),
                            messageCount = 2u,
                            unreadCount = 0u,
                            lastDate = now,
                            hasAttachments = false,
                            isFlagged = true,
                            newestMessageId = 1,
                        ),
                        ThreadSummary(
                            threadId = 8,
                            subject = "Subject 2",
                            participants = listOf("Sender 2"),
                            messageCount = 1u,
                            unreadCount = 0u,
                            lastDate = now - 2,
                            hasAttachments = false,
                            isFlagged = false,
                            newestMessageId = 2,
                        ),
                    ),
            )
        showList(right = SwipeAction.FLAG, left = SwipeAction.ARCHIVE)
        val thread = focused("Conversation 9")
        assertEquals(listOf(string(R.string.message_unflag), string(R.string.message_archive)), labels(thread))
        run(thread, string(R.string.message_unflag))
        assertEquals(listOf(9L to SwipeAction.FLAG), threadSwipes)
        assertTrue("not run as a message", swiped.isEmpty())

        // A one-message conversation is a message row, with the message's own actions.
        val single = focused("Sender 2")
        assertEquals(listOf(string(R.string.message_flag), string(R.string.message_archive)), labels(single))
        run(single, string(R.string.message_archive))
        assertEquals(listOf(2L to SwipeAction.ARCHIVE), swiped)
        assertActionsOnlyOnClickableNodes(expected = 2)
    }

    @Test
    fun aMessageInAConversationOffersItsActions() {
        compose.setContent {
            MailcraneTheme {
                ConversationContent(
                    title = "Lunch?",
                    messages = listOf(message(1), message(2, seen = false)),
                    onBack = {},
                    onOpenMessage = {},
                    swipe = handlers(SwipeAction.ARCHIVE, SwipeAction.READ_UNREAD),
                )
            }
        }
        compose.waitForIdle()
        val row = focused("Sender 2")
        assertEquals(listOf(string(R.string.message_archive), string(R.string.message_mark_read)), labels(row))
        run(row, string(R.string.message_mark_read))
        assertEquals(listOf(2L to SwipeAction.READ_UNREAD), swiped)
        assertActionsOnlyOnClickableNodes(expected = 2)
    }
}
