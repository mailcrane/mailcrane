package app.mailcrane.settings

import android.app.Application
import android.os.SystemClock
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import app.mailcrane.core.AccountSettingsCore
import app.mailcrane.core.SenderTrustChanges
import app.mailcrane.core.TrustKind
import app.mailcrane.core.TrustedImageSender
import app.mailcrane.core.TrustedImagesFailure
import app.mailcrane.ui.theme.MailcraneTheme
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The core's trusted image senders for the tests: one list per account, in memory, as the store keeps them. */
private class FakeTrustedSenders(
    vararg initial: Pair<Long, List<TrustedImageSender>>,
) : AccountSettingsCore by FakeSettings() {
    val lists = initial.associate { (id, list) -> id to list.toMutableList() }.toMutableMap()
    val removed = mutableListOf<Pair<Long, String>>()
    val trusted = mutableListOf<Triple<Long, TrustKind, String>>()
    val unreadable = mutableSetOf<Long>()
    var removeFails = false

    /** When set, saves wait for it: the core is still working when the test moves on. */
    var gate: CompletableDeferred<Unit>? = null

    /** The store drops an account's rows with it (ON DELETE CASCADE). */
    fun removeAccount(id: Long) {
        lists.remove(id)
    }

    override suspend fun listTrustedImageSenders(accountId: Long): List<TrustedImageSender> {
        if (accountId in unreadable) throw TrustedImagesFailure.Storage()
        return lists[accountId].orEmpty().toList()
    }

    override suspend fun untrustImageSender(
        accountId: Long,
        kind: TrustKind,
        value: String,
    ) {
        gate?.await()
        if (removeFails) throw TrustedImagesFailure.Storage()
        removed += accountId to value
        lists[accountId]?.removeAll { it.kind == kind && it.value == value }
    }

    override suspend fun trustImageSender(
        accountId: Long,
        kind: TrustKind,
        value: String,
    ) {
        gate?.await()
        // A removed account's id has no row to point at: the store's foreign key refuses it.
        val list = lists[accountId] ?: throw TrustedImagesFailure.Storage()
        trusted += Triple(accountId, kind, value)
        // INSERT OR IGNORE, as the core's `trust`.
        if (list.none { it.kind == kind && it.value == value }) list += TrustedImageSender(kind, value, 99)
    }
}

private val ANA = TrustedImageSender(TrustKind.ADDRESS, "ana@example.org", 1)
private val BEN = TrustedImageSender(TrustKind.ADDRESS, "Ben@example.net", 2)
private val SHOP = TrustedImageSender(TrustKind.DOMAIN, "shop.example", 3)
private val NEWS = TrustedImageSender(TrustKind.DOMAIN, "news.example.com", 4)

private val WORK = TrustedImagesAccount(7, "me@example.com", 1)
private val HOME = TrustedImagesAccount(8, "me@example.org", 2)

/** #555, its own page since #2024: every account's trusted image senders, sorted, searched, removed with Undo. */
@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class TrustedImageSendersTest {
    @get:Rule
    val compose = createComposeRule()

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    private fun viewModel(
        core: FakeTrustedSenders,
        trust: SenderTrustChanges = SenderTrustChanges(),
        accounts: List<TrustedImagesAccount> = listOf(WORK),
    ) = TrustedImageSendersViewModel(core, trust).apply {
        clock = { 0L }
        setAccounts(accounts)
    }

    private fun TrustedImageSendersViewModel.senders(accountId: Long = WORK.id) =
        state.value.sections
            .single { it.account.id == accountId }
            .senders

    private fun TrustedImageSendersViewModel.offer(): RemovedSender {
        val offer = state.value.undo
        assertNotNull("an Undo is on offer", offer)
        return offer ?: error("unreachable")
    }

    @Test
    fun domainsComeFirstThenAddressesEachAToZ() {
        val vm = viewModel(FakeTrustedSenders(WORK.id to listOf(BEN, SHOP, ANA, NEWS)))
        // Case aside: "Ben" sorts after "ana".
        assertEquals(listOf(NEWS, SHOP, ANA, BEN), vm.senders())
        assertEquals(4, vm.state.value.count)
    }

    /** #921: the row's count shows nothing until the lists are read, never a default. */
    @Test
    fun theCountIsUnsetUntilTheListsAreRead() {
        val vm = TrustedImageSendersViewModel(FakeTrustedSenders(WORK.id to listOf(ANA)), SenderTrustChanges())
        assertNull(vm.state.value.count)
        assertFalse(vm.state.value.loaded)
        vm.setAccounts(listOf(WORK))
        assertEquals(1, vm.state.value.count)
    }

    @Test
    fun eachAccountHasItsOwnSectionAndTheSearchCoversThemAll() {
        val core = FakeTrustedSenders(WORK.id to listOf(ANA, SHOP), HOME.id to listOf(BEN))
        val vm = viewModel(core, accounts = listOf(WORK, HOME))
        assertEquals(
            listOf(WORK, HOME),
            vm.state.value.sections
                .map { it.account },
        )
        assertEquals(3, vm.state.value.count)
        vm.setQuery("EXAMPLE")
        var state = vm.state.value
        assertEquals(listOf(SHOP, ANA), state.shown(state.sections[0]))
        assertEquals(listOf(BEN), state.shown(state.sections[1]))
        vm.setQuery("ben")
        state = vm.state.value
        assertEquals(emptyList<TrustedImageSender>(), state.shown(state.sections[0]))
        assertEquals(listOf(BEN), state.shown(state.sections[1]))
    }

    @Test
    fun theSearchFieldShowsPastTenEntriesAndStaysWhileItHoldsText() {
        val many = (1..11).map { TrustedImageSender(TrustKind.ADDRESS, "s$it@example.org", it.toLong()) }
        val core = FakeTrustedSenders(WORK.id to many.take(6), HOME.id to many.drop(6))
        val vm = viewModel(core, accounts = listOf(WORK, HOME))
        assertTrue("11 entries in all", vm.state.value.showsSearch)
        vm.setQuery("s1")
        vm.remove(WORK.id, many[0])
        assertEquals(10, vm.state.value.count)
        assertTrue("it has text", vm.state.value.showsSearch)
        vm.setQuery("")
        assertFalse(vm.state.value.showsSearch)
    }

    @Test
    fun removingASenderStopsTrustingItAtOnceAndOffersUndo() {
        val core = FakeTrustedSenders(WORK.id to listOf(ANA, SHOP))
        val trust = SenderTrustChanges()
        val vm = viewModel(core, trust)
        vm.remove(WORK.id, ANA)
        assertEquals(listOf(7L to "ana@example.org"), core.removed)
        assertEquals("open messages are told", 1L, trust.version.value)
        assertEquals(listOf(SHOP), vm.senders())
        assertEquals(RemovedSender(WORK.id, ANA), vm.state.value.undo)
        assertNull(vm.state.value.removeFailed)
    }

    @Test
    fun undoPutsTheSameEntryBackWithTheCoresTrust() {
        val core = FakeTrustedSenders(WORK.id to listOf(ANA, SHOP))
        val trust = SenderTrustChanges()
        val vm = viewModel(core, trust)
        vm.remove(WORK.id, ANA)
        vm.undo(vm.offer())
        assertEquals(listOf(Triple(7L, TrustKind.ADDRESS, "ana@example.org")), core.trusted)
        assertEquals("open messages are told again", 2L, trust.version.value)
        assertEquals(listOf(SHOP.value, ANA.value), vm.senders().map { it.value })
        assertNull(vm.state.value.undo)
    }

    @Test
    fun undoTwiceLeavesOneEntry() {
        val core = FakeTrustedSenders(WORK.id to listOf(ANA))
        val vm = viewModel(core)
        vm.remove(WORK.id, ANA)
        val offer = vm.offer()
        vm.undo(offer)
        vm.undo(offer)
        assertEquals(1, core.trusted.size)
        assertEquals(listOf(ANA.value), vm.senders().map { it.value })
    }

    @Test
    fun anUndoThatIsOverDoesNothing() {
        val core = FakeTrustedSenders(WORK.id to listOf(ANA))
        val vm = viewModel(core)
        vm.remove(WORK.id, ANA)
        val offer = vm.offer()
        vm.undoOver(offer)
        vm.undo(offer)
        assertTrue(core.trusted.isEmpty())
        assertTrue(vm.senders().isEmpty())
    }

    @Test
    fun aRemovedAccountsSectionAndItsUndoGo() {
        val core = FakeTrustedSenders(WORK.id to listOf(ANA), HOME.id to listOf(BEN))
        val vm = viewModel(core, accounts = listOf(WORK, HOME))
        vm.remove(HOME.id, BEN)
        val offer = vm.offer()
        core.removeAccount(HOME.id)
        vm.setAccounts(listOf(WORK))
        assertEquals(
            listOf(WORK),
            vm.state.value.sections
                .map { it.account },
        )
        assertNull(vm.state.value.undo)
        // A late tap on the snackbar: nothing comes back, and nothing fails.
        vm.undo(offer)
        assertTrue(core.trusted.isEmpty())
    }

    @Test
    fun anUndoForAnAccountRemovedMeanwhileFailsQuietly() {
        val core = FakeTrustedSenders(WORK.id to listOf(ANA), HOME.id to listOf(BEN))
        val vm = viewModel(core, accounts = listOf(WORK, HOME))
        vm.remove(HOME.id, BEN)
        // The account goes before the page hears of it.
        core.removeAccount(HOME.id)
        vm.undo(vm.offer())
        assertTrue(core.trusted.isEmpty())
        assertNull(vm.state.value.undo)
    }

    /** #2024 self-review: Undo that fails for an account still there says so, as the sender stays removed. */
    @Test
    fun aFailedUndoSaysSo() {
        val core = FakeTrustedSenders(WORK.id to listOf(ANA))
        val vm = viewModel(core)
        vm.remove(WORK.id, ANA)
        val offer = vm.offer()
        // The store refuses the write, the account still listed.
        core.lists.remove(WORK.id)
        vm.undo(offer)
        assertEquals("ana@example.org", vm.state.value.undoFailed)
    }

    /** #2024 self-review: the account page's row keeps the view model, but not the page's search or Undo. */
    @Test
    fun closingThePageClearsItsSearchAndUndo() {
        val core = FakeTrustedSenders(WORK.id to listOf(ANA, SHOP))
        val vm = viewModel(core)
        vm.setQuery("shop")
        vm.remove(WORK.id, ANA)
        vm.closed()
        assertEquals("", vm.state.value.query)
        assertNull(vm.state.value.undo)
        assertEquals(listOf(SHOP), vm.senders())
    }

    /**
     * #2036 review: a removal or Undo still saving when the page closes runs on, but its Undo or failure never shows
     * on the next opening.
     */
    @Test
    fun aSaveThatEndsAfterThePageClosedLeavesNothingForTheNextOpening() {
        val core = FakeTrustedSenders(WORK.id to listOf(ANA, SHOP))
        val vm = viewModel(core)
        core.gate = CompletableDeferred()
        vm.remove(WORK.id, ANA)
        vm.closed()
        core.gate?.complete(Unit)
        assertNull(vm.state.value.undo)
        assertEquals(listOf(SHOP), vm.senders())

        core.removeFails = true
        core.gate = CompletableDeferred()
        vm.remove(WORK.id, SHOP)
        vm.closed()
        core.gate?.complete(Unit)
        assertNull(vm.state.value.removeFailed)

        core.removeFails = false
        core.gate = null
        vm.remove(WORK.id, SHOP)
        val offer = vm.offer()
        core.lists.remove(WORK.id)
        core.gate = CompletableDeferred()
        vm.undo(offer)
        vm.closed()
        core.gate?.complete(Unit)
        assertNull(vm.state.value.undoFailed)
    }

    @Test
    fun aSearchStillSaysAListCouldNotBeRead() {
        val core = FakeTrustedSenders(WORK.id to listOf(ANA), HOME.id to listOf(BEN)).apply { unreadable += HOME.id }
        showPage(viewModel(core, accounts = listOf(WORK, HOME)).apply { setQuery("zzz") })
        compose.onNodeWithText("Couldn’t read the trusted senders.").assertExists()
        compose.onAllNodesWithText("No senders match", substring = true).assertCountEquals(0)
        // The count would leave the unreadable list out.
        compose.onAllNodesWithText("1 sender").assertCountEquals(0)
    }

    @Test
    fun aFailedRemovalKeepsTheSenderAndSaysSo() {
        val core = FakeTrustedSenders(WORK.id to listOf(ANA)).apply { removeFails = true }
        val trust = SenderTrustChanges()
        val vm = viewModel(core, trust)
        vm.remove(WORK.id, ANA)
        assertEquals(listOf(ANA), vm.senders())
        assertEquals("ana@example.org", vm.state.value.removeFailed)
        assertNull(vm.state.value.undo)
        assertEquals(0L, trust.version.value)
    }

    @Test
    fun anUnreadableListSaysSoForItsAccountOnly() {
        val core = FakeTrustedSenders(WORK.id to listOf(ANA), HOME.id to listOf(BEN)).apply { unreadable += HOME.id }
        val vm = viewModel(core, accounts = listOf(WORK, HOME))
        val (work, home) = vm.state.value.sections
        assertEquals(listOf(ANA), work.senders)
        assertFalse(work.unreadable)
        assertTrue(home.unreadable)
    }

    /** #555 review: a sender trusted elsewhere shows on the page, and a failed read is tried again then. */
    @Test
    fun aTrustChangeElsewhereReadsTheListsAgain() {
        val core = FakeTrustedSenders(WORK.id to listOf(ANA)).apply { unreadable += WORK.id }
        val trust = SenderTrustChanges()
        val vm = viewModel(core, trust)
        assertTrue(
            vm.state.value.sections
                .single()
                .unreadable,
        )
        core.unreadable.clear()
        core.lists.getValue(WORK.id) += SHOP
        trust.changed()
        assertEquals(listOf(SHOP, ANA), vm.senders())
    }

    private fun showPage(vm: TrustedImageSendersViewModel) =
        compose.setContent {
            MailcraneTheme {
                val state by vm.state.collectAsStateWithLifecycle()
                TrustedImageSendersContent(
                    state = state,
                    onBack = {},
                    onQuery = vm::setQuery,
                    onRemove = vm::remove,
                    onUndo = vm::undo,
                    onUndoOver = vm::undoOver,
                )
            }
        }

    @Test
    fun thePageRemovesAnEntryAndUndoBringsItBack() {
        val core = FakeTrustedSenders(WORK.id to listOf(ANA, SHOP))
        // The page's clock: the Undo window runs from the removal.
        showPage(viewModel(core).apply { clock = SystemClock::uptimeMillis })
        compose.onNodeWithText("Pictures from senders you trust").assertExists()
        compose.onNodeWithText("2 senders").assertExists()
        compose.onNodeWithText("Only this address").assertExists()
        // The core matches the exact domain only (ADR 0012).
        compose.onNodeWithText("Only shop.example, not its subdomains").assertExists()
        // One account: no account header.
        compose.onNodeWithTag("trusted-images-account-7").assertDoesNotExist()
        compose.onNodeWithContentDescription("Remove ana@example.org").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("ana@example.org").assertDoesNotExist()
        compose.onNodeWithText("Removed ana@example.org").assertExists()
        compose.onNodeWithText("Undo").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("ana@example.org").assertExists()
        assertEquals(1, core.trusted.size)
    }

    @Test
    fun severalAccountsEachGetAHeaderAndTheEmptyStateIsNotRepeated() {
        val core = FakeTrustedSenders(WORK.id to listOf(ANA), HOME.id to emptyList())
        showPage(viewModel(core, accounts = listOf(WORK, HOME)))
        compose.onNodeWithTag("trusted-images-account-7").assert(hasText("me@example.com"))
        compose.onNodeWithTag("trusted-images-account-8").assert(hasText("me@example.org"))
        compose.onNodeWithText("None yet").assertExists()
        compose.onAllNodesWithText("When a message’s pictures are blocked", substring = true).assertCountEquals(0)
    }

    @Test
    fun nothingTrustedAnywhereShowsTheEmptyStateOnce() {
        val core = FakeTrustedSenders(WORK.id to emptyList(), HOME.id to emptyList())
        showPage(viewModel(core, accounts = listOf(WORK, HOME)))
        compose
            .onAllNodesWithText(
                "When a message’s pictures are blocked, choose “Always show images” in the banner’s menu to add its sender here.",
            ).assertCountEquals(1)
    }

    @Test
    fun theRowShowsTheCountOnceReadAndOpensThePage() {
        var state by mutableStateOf(TrustedImagesState())
        var opened = 0
        compose.setContent { MailcraneTheme { TrustedImagesRowContent(state, onOpen = { opened++ }) } }
        compose.onNodeWithTag(TRUSTED_IMAGES_TAG).assert(hasText("Pictures from senders you trust"))
        compose.onAllNodesWithText("None yet").assertCountEquals(0)
        compose.onAllNodesWithText("0 senders").assertCountEquals(0)
        state = TrustedImagesState(loaded = true, sections = listOf(TrustedImagesSection(WORK)))
        compose.onNodeWithText("None yet").assertExists()
        state = TrustedImagesState(loaded = true, sections = listOf(TrustedImagesSection(WORK, listOf(SHOP, ANA, BEN))))
        compose.onNodeWithText("3 senders").assertExists()
        compose.onNodeWithTag(TRUSTED_IMAGES_TAG).performClick()
        assertEquals(1, opened)
    }
}
