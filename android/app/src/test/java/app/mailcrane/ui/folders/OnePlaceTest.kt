package app.mailcrane.ui.folders

import android.app.Application
import android.content.res.Configuration
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.material3.PermanentNavigationDrawer
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.hasScrollToIndexAction
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performScrollToIndex
import androidx.lifecycle.SavedStateHandle
import androidx.lifecycle.ViewModel
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.ViewModelStore
import androidx.lifecycle.viewmodel.compose.rememberViewModelStoreOwner
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.lifecycle.viewmodel.initializer
import androidx.lifecycle.viewmodel.viewModelFactory
import app.mailcrane.core.BulkSelection
import app.mailcrane.core.InlinePart
import app.mailcrane.core.LinkCheck
import app.mailcrane.core.LinkWarning
import app.mailcrane.core.MailboxCore
import app.mailcrane.core.MessageAction
import app.mailcrane.core.MessageCore
import app.mailcrane.core.MessageDetail
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.SenderTrustChanges
import app.mailcrane.core.SnoozeInfo
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.core.SyncFailure
import app.mailcrane.security.AppLock
import app.mailcrane.settings.FakeAppSettings
import app.mailcrane.ui.MailLayout
import app.mailcrane.ui.MailPanes
import app.mailcrane.ui.conversation.CardOnAndOff
import app.mailcrane.ui.conversation.ConversationContent
import app.mailcrane.ui.conversation.ConversationScreen
import app.mailcrane.ui.conversation.ConversationViewModel
import app.mailcrane.ui.conversation.FakeThreadCore
import app.mailcrane.ui.conversation.LoadWhenVisible
import app.mailcrane.ui.conversation.threadMessage
import app.mailcrane.ui.message.MessageEffect
import app.mailcrane.ui.message.MessageViewModel
import app.mailcrane.ui.messagelist.TestUndoClock
import app.mailcrane.ui.messagelist.UndoHandOff
import app.mailcrane.ui.search.SearchScreen
import app.mailcrane.ui.search.SearchViewModel
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.util.concurrent.ConcurrentLinkedQueue

private const val THREAD = 5L
private const val OTHER_THREAD = 6L
private const val MESSAGES = 30L

/**
 * #3234: a rotation that switches between one pane and two (or three) keeps what the screen saves. The host has the
 * shape of `MailboxScreen`: one screen lambda in a [rememberOnePlace], called on its own in one pane and from
 * `MailPanes`' list otherwise, with the state holder and [ForgetClosedState]. The activity is really recreated.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class OnePlaceTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private var layout by mutableStateOf(MailLayout.ONE_PANE)
    private var openThread by mutableStateOf<Long?>(THREAD)

    /** A message open over the conversation in one pane, beside it otherwise. */
    private var messageOpen by mutableStateOf(false)

    /** The message the conversation marks as open beside it; none in one pane. */
    private var marked by mutableStateOf<Long?>(null)

    private val core = FakeThreadCore().apply { thread = (1..MESSAGES).map { threadMessage(it) } }
    private val models =
        listOf(THREAD, OTHER_THREAD).associateWith {
            ConversationViewModel(core, FakeAppSettings(), it, TestUndoClock(), UndoHandOff())
        }

    @Composable
    private fun Mailbox(screen: @Composable (Long) -> Unit) {
        val saved = rememberSaveableStateHolder()
        ForgetClosedState(saved, openThread?.let { "thread-$it" })
        val place = rememberOnePlace()
        val conversation: @Composable () -> Unit = {
            openThread?.let { id -> key(id) { saved.SaveableStateProvider("thread-$id") { screen(id) } } }
        }
        if (layout == MailLayout.ONE_PANE) {
            if (messageOpen) {
                openThread?.let { CoveredConversation(it, null, marked ?: MESSAGES + 1, models.getValue(it)) }
                Text("message")
                return
            }
            if (openThread != null) {
                place(conversation)
                return
            }
        }
        val panes: @Composable () -> Unit = {
            MailPanes(
                layout,
                list = { if (openThread != null) place(conversation) else Text("folder") },
                detail = { Text("message") },
            )
        }
        if (layout == MailLayout.THREE_PANES) PermanentNavigationDrawer(drawerContent = {}) { panes() } else panes()
    }

    private lateinit var screen: @Composable (Long) -> Unit

    private fun show(content: @Composable (Long) -> Unit) {
        screen = content
        setContent()
    }

    private fun setContent() {
        compose.activityRule.scenario.onActivity { activity ->
            activity.setContent {
                // Each layout has its own width, as on a phone that rotates.
                val turned =
                    Configuration(LocalConfiguration.current).apply {
                        screenWidthDp = if (layout == MailLayout.ONE_PANE) 400 else 900
                    }
                CompositionLocalProvider(LocalConfiguration provides turned) {
                    MailcraneTheme { Mailbox(screen) }
                }
            }
        }
        compose.waitForIdle()
    }

    /** A rotation: the activity is saved and made again, and the new one has layout [to]. */
    private fun rotate(to: MailLayout) {
        compose.activityRule.scenario.recreate()
        layout = to
        setContent()
    }

    @Composable
    private fun Conversation(id: Long) {
        ConversationScreen(
            threadId = id,
            title = "Lunch",
            onBack = {},
            onOpenMessage = {},
            viewModel = models.getValue(id),
            closing = { openThread != id },
            openMessageIds = markedMessages(layout, marked, marked),
            expandedBody = {},
        )
    }

    /** Shows the conversation with every message a row of its own, so there is something to scroll. */
    private fun showConversation() {
        show { Conversation(it) }
        revealAll()
    }

    private fun revealAll() {
        compose.runOnIdle { models.values.forEach { it.revealFold((1..MESSAGES).toList()) } }
        compose.waitForIdle()
    }

    /** Where a list is: its first visible row and offset, as the lazy list reports them together. */
    private fun position(list: SemanticsMatcher = hasTestTag("conversation")): Float =
        compose
            .onNode(list)
            .fetchSemanticsNode()
            .config[SemanticsProperties.VerticalScrollAxisRange]
            .value()

    private fun scrollTo(index: Int) {
        compose.onNodeWithTag("conversation").performScrollToIndex(index)
        compose.waitForIdle()
    }

    @Test
    fun aRotationToTheOtherLayoutAndBackKeepsTheScroll() {
        showConversation()
        val opened = position()
        scrollTo(7)
        val scrolled = position()
        assertNotEquals("scrolled away from where it opened", opened, scrolled)
        for (to in listOf(MailLayout.TWO_PANES, MailLayout.ONE_PANE, MailLayout.THREE_PANES, MailLayout.TWO_PANES)) {
            rotate(to)
            assertEquals("in $to", scrolled, position())
        }
    }

    /** A resize that changes the layout without a new activity moves the conversation, still in its place. */
    @Test
    fun aLayoutSwitchWithoutARecreateKeepsTheScroll() {
        showConversation()
        scrollTo(7)
        val scrolled = position()
        for (to in listOf(MailLayout.TWO_PANES, MailLayout.ONE_PANE)) {
            layout = to
            compose.waitForIdle()
            assertEquals("in $to", scrolled, position())
        }
    }

    @Test
    fun aRotationWhileAMessageCoversTheConversationKeepsTheScroll() {
        showConversation()
        scrollTo(7)
        val scrolled = position()
        messageOpen = true
        compose.waitForIdle()
        compose.onNodeWithTag("conversation").assertDoesNotExist()
        rotate(MailLayout.TWO_PANES)
        assertEquals(scrolled, position())
        rotate(MailLayout.ONE_PANE)
        compose.onNodeWithTag("conversation").assertDoesNotExist()
        messageOpen = false
        compose.waitForIdle()
        assertEquals("back from the message", scrolled, position())
    }

    /** A message opened in one pane is no step of J or K in two: the list doesn't leave its place for it. */
    @Test
    fun aMessageOpenedInOnePaneIsntFollowedAfterTheRotation() {
        layout = MailLayout.TWO_PANES
        marked = 1L
        messageOpen = true
        showConversation()
        // A step in two panes, so the list has followed a message.
        marked = 2L
        compose.waitForIdle()
        messageOpen = false
        rotate(MailLayout.ONE_PANE)
        scrollTo(7)
        val scrolled = position()
        marked = 3L
        messageOpen = true
        compose.waitForIdle()
        rotate(MailLayout.TWO_PANES)
        assertEquals(scrolled, position())
    }

    /** The same for J and K in one pane with the message open, after two panes had followed one (#3234 review). */
    @Test
    fun aStepInOnePaneIsntFollowedAfterTheRotationBack() {
        layout = MailLayout.TWO_PANES
        marked = 1L
        messageOpen = true
        showConversation()
        marked = 2L
        compose.waitForIdle()
        val start = position()
        rotate(MailLayout.ONE_PANE)
        marked = MESSAGES - 5
        compose.waitForIdle()
        rotate(MailLayout.TWO_PANES)
        assertEquals("the step in one pane moved nothing", start, position())
        // One in two panes still does.
        marked = MESSAGES - 4
        compose.waitForIdle()
        assertNotEquals("a step in two panes", start, position())
    }

    /** #1869: a card a message covers after the rotation is off the screen, so it reads again on Back. */
    @Test
    fun aCardCoveredByTheRotationReadsAgainOnBack() {
        layout = MailLayout.TWO_PANES
        messageOpen = true
        showConversation()
        val model = models.getValue(THREAD)
        // The test's cards have no body of their own, so the card is put on by hand.
        compose.runOnIdle { assertTrue(model.cardOn(1L)) }
        rotate(MailLayout.ONE_PANE)
        compose.onNodeWithTag("conversation").assertDoesNotExist()
        compose.runOnIdle { assertTrue("covered: back later", model.cardOn(1L)) }
    }

    @Test
    fun anotherConversationAfterARotationStartsAtItsOwnPlace() {
        showConversation()
        openThread = OTHER_THREAD
        compose.waitForIdle()
        val fresh = position()
        openThread = THREAD
        compose.waitForIdle()
        revealAll()
        scrollTo(7)
        rotate(MailLayout.TWO_PANES)
        assertNotEquals(fresh, position())
        openThread = OTHER_THREAD
        compose.waitForIdle()
        revealAll()
        assertEquals(fresh, position())
    }

    /** #1312 stays true: a conversation closed after a rotation keeps nothing for its next opening. */
    @Test
    fun aConversationClosedAfterARotationOpensAfresh() {
        showConversation()
        val fresh = position()
        scrollTo(7)
        assertNotEquals(fresh, position())
        rotate(MailLayout.TWO_PANES)
        openThread = null
        compose.waitForIdle()
        compose.onNodeWithText("folder").assertExists()
        openThread = THREAD
        compose.waitForIdle()
        revealAll()
        assertEquals(fresh, position())
    }

    @Test
    fun aCardOnceOpenedStaysOpenedInTheOtherLayout() {
        var onScreen by mutableStateOf(true)
        show {
            LoadWhenVisible(shown = false, visible = onScreen) { Text("body") }
        }
        compose.onNodeWithText("body").assertExists()
        // From here only the saved flag shows the body.
        onScreen = false
        compose.waitForIdle()
        for (to in listOf(MailLayout.TWO_PANES, MailLayout.ONE_PANE)) {
            rotate(to)
            compose.onNodeWithText("body").assertExists()
        }
    }

    /** #2914 in the other layout: a held card gives the list its place back when the hold ends after the switch. */
    @Test
    fun aHeldCardsPlaceSurvivesTheSwitch() {
        var held by mutableStateOf(emptySet<Long>())
        val messages = core.thread
        show {
            ConversationContent(
                title = "Lunch",
                messages = messages,
                onBack = {},
                expanded = messages.mapTo(HashSet()) { it.id },
                held = held,
            )
        }
        scrollTo(7)
        val before = position()
        held = setOf(messages[7].id)
        compose.waitForIdle()
        assertNotEquals("the held card has no height, so the list is on the next one", before, position())
        rotate(MailLayout.TWO_PANES)
        rotate(MailLayout.ONE_PANE)
        held = emptySet()
        compose.waitForIdle()
        assertEquals(before, position())
    }

    /** Not private: the factory makes it by reflection. */
    internal class CardModel : ViewModel() {
        var cleared = false

        override fun onCleared() {
            cleared = true
        }
    }

    /** The cards' store, made as `ConversationScreen` makes it: its own needs Hilt, which this host hasn't. */
    @Test
    fun theCardsStoreIsTheSameAfterTheSwitchAndClearedOnClose() {
        val stores = mutableListOf<ViewModelStore>()
        show { id ->
            val owner = key(id) { rememberViewModelStoreOwner() }
            SideEffect { if (stores.lastOrNull() !== owner.viewModelStore) stores += owner.viewModelStore }
        }
        val model =
            compose.runOnIdle {
                ViewModelProvider(stores.single(), ViewModelProvider.NewInstanceFactory())[CardModel::class.java]
            }
        for (to in listOf(MailLayout.TWO_PANES, MailLayout.ONE_PANE, MailLayout.TWO_PANES)) {
            rotate(to)
            assertSame("in $to", stores.first(), stores.last())
            assertFalse("in $to", model.cleared)
        }
        openThread = null
        compose.waitForIdle()
        assertTrue("closed: its cards' view models go", model.cleared)
    }

    /** The view model of the one expanded card, each time it's composed: the same object if its store lived on. */
    private val cardModels = mutableListOf<MessageViewModel>()

    private val cardCore = UnreadableMessages()

    /** Shows the conversation with cards that come on and leave as the app's do, in a store like the app's. */
    private fun showCards() =
        show { id ->
            val store = key(id) { rememberViewModelStoreOwner() }
            ConversationScreen(
                threadId = id,
                title = "Lunch",
                onBack = {},
                onOpenMessage = {},
                viewModel = models.getValue(id),
                closing = { openThread != id },
                expandedBody = { message ->
                    val card =
                        viewModel<MessageViewModel>(
                            viewModelStoreOwner = store,
                            key = "message-${message.id}",
                            factory = viewModelFactory { initializer { cardModel(message.id) } },
                        )
                    CardOnAndOff(message.id, shown = true, models.getValue(id), card)
                    SideEffect { if (cardModels.lastOrNull() !== card) cardModels += card }
                },
            )
        }

    private fun cardModel(id: Long): MessageViewModel {
        val settings = FakeAppSettings()
        return MessageViewModel(
            cardCore,
            settings,
            { it },
            // Every web link stops at the preview.
            { _, _, _ -> LinkCheck("192.0.2.1", "", false, listOf(LinkWarning.IpAddress)) },
            SenderTrustChanges(),
            TestUndoClock(),
            UndoHandOff(),
            {},
            {},
            AppLock(settings),
            SavedStateHandle(),
            id,
            true,
        )
    }

    /** A link waiting to open and a link's preview, as after two taps the screen hasn't acted on yet. */
    private fun leaveWaiting(card: MessageViewModel) {
        compose.runOnIdle {
            card.effects.post(MessageEffect.OpenLink("https://example.org/"))
            card.onLinkTapped("https://192.0.2.1/")
        }
        compose.waitForIdle()
        compose.runOnIdle { assertNotNull("the preview is up", card.linkPreview.value) }
    }

    /**
     * #3234 review: the covered cards' view models live on, so what they had waiting must be dropped, or it would open
     * by itself on Back.
     */
    @Test
    fun aCardCoveredByTheRotationOpensNothingByItselfOnBack() {
        layout = MailLayout.TWO_PANES
        messageOpen = true
        showCards()
        val card = compose.runOnIdle { cardModels.single() }
        leaveWaiting(card)
        rotate(MailLayout.ONE_PANE)
        compose.onNodeWithTag("conversation").assertDoesNotExist()
        messageOpen = false
        compose.waitForIdle()
        compose.onNodeWithTag("conversation").assertExists()
        compose.runOnIdle {
            assertSame("its view model outlived the cover", card, cardModels.single())
            assertEquals(emptyList<Any>(), card.effects.items.value)
            assertNull(card.linkPreview.value)
        }
    }

    /** #1514: the reader over the conversation reads on from the core's copy, so its own card doesn't close that. */
    @Test
    fun aCoveredCardClosesItsMessageUnlessTheReaderShowsIt() {
        layout = MailLayout.TWO_PANES
        messageOpen = true
        marked = MESSAGES
        showCards()
        val card = compose.runOnIdle { cardModels.single() }
        leaveWaiting(card)
        rotate(MailLayout.ONE_PANE)
        compose.runOnIdle { assertNull("it left for good all the same", card.linkPreview.value) }
        rotate(MailLayout.TWO_PANES)
        marked = 1L
        compose.waitForIdle()
        assertEquals("open in the reader", emptyList<Long>(), cardCore.closed.toList())
        rotate(MailLayout.ONE_PANE)
        // Dropped on a thread of its own.
        compose.waitUntil(5_000) { cardCore.closed.toList() == listOf(MESSAGES) }
    }

    /** A card the rotation puts up again keeps what waits, as before. */
    @Test
    fun aCardShownAgainAfterTheRotationKeepsWhatWaits() {
        layout = MailLayout.TWO_PANES
        messageOpen = true
        showCards()
        val card = compose.runOnIdle { cardModels.single() }
        leaveWaiting(card)
        rotate(MailLayout.THREE_PANES)
        compose.runOnIdle {
            assertSame(card, cardModels.single())
            assertEquals(1, card.effects.items.value.size)
            assertNotNull(card.linkPreview.value)
        }
    }

    /** The search results are placed the same way. */
    @Test
    fun theSearchResultsKeepTheirScrollAndQuery() {
        val found = core.thread
        val searched =
            object : MailboxCore by core {
                override suspend fun searchMessages(
                    accountId: Long,
                    folderId: Long?,
                    query: String,
                    limit: Int,
                    offset: Int,
                ): List<MessageSummary> = found.drop(offset).take(limit)
            }
        val vm = SearchViewModel(searched, FakeAppSettings(), 1L, 7L, TestUndoClock(), UndoHandOff())
        show {
            SearchScreen(
                accountId = 1L,
                folderId = 7L,
                onOpenMessage = {},
                onBack = {},
                onOpenDraft = {},
                viewModel = vm,
            )
        }
        compose.runOnIdle {
            vm.onQueryChange("lunch")
            vm.submit()
        }
        val results = hasScrollToIndexAction()
        compose.waitUntil(5_000) { compose.onAllNodes(results).fetchSemanticsNodes().isNotEmpty() }
        compose.onNode(results).performScrollToIndex(9)
        compose.waitForIdle()
        val scrolled = position(results)
        assertNotEquals(0f, scrolled)
        for (to in listOf(MailLayout.TWO_PANES, MailLayout.ONE_PANE)) {
            rotate(to)
            assertEquals("in $to", scrolled, position(results))
            compose.onNodeWithText("lunch").assertExists()
        }
    }
}

/** A core none of whose messages can be read: the cards' tests are about what waits, not about the message. */
private class UnreadableMessages : MessageCore {
    /** The messages whose decrypted copy was dropped, from any thread. */
    val closed = ConcurrentLinkedQueue<Long>()

    override fun closeMessage(messageId: Long) {
        closed += messageId
    }

    override suspend fun getMessage(
        messageId: Long,
        allowRemote: Boolean,
    ): MessageDetail = throw SyncFailure.Failed(SyncErrorKind.STORAGE)

    override suspend fun fetchBody(messageId: Long) = Unit

    override suspend fun markRead(messageId: Long) = Unit

    override suspend fun applyAction(
        messageId: Long,
        action: MessageAction,
    ) = Unit

    override suspend fun swipeAction(
        messageId: Long,
        action: MessageAction,
        undoable: Boolean,
    ) = Unit

    override suspend fun countDeletedForGood(selection: BulkSelection): Int = 0

    override suspend fun snooze(
        messageId: Long,
        wakeAt: Long,
    ) = Unit

    override suspend fun unsnooze(messageId: Long) = Unit

    override suspend fun snoozeInfo(messageId: Long): SnoozeInfo? = null

    override fun inlineParts(messageId: Long): Map<String, InlinePart?>? = null

    override fun inlinePart(
        messageId: Long,
        contentId: String,
    ): InlinePart? = null
}
