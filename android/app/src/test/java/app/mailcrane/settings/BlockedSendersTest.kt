package app.mailcrane.settings

import android.app.Application
import androidx.compose.runtime.getValue
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertWidthIsAtLeast
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import app.mailcrane.core.AccountSettingsCore
import app.mailcrane.core.BlockFailure
import app.mailcrane.core.BlockedSenderInfo
import app.mailcrane.core.BlockedSenderKind
import app.mailcrane.core.MailboxCore
import app.mailcrane.ui.theme.MailcraneTheme
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The core's blocked senders for the tests: one list per account, oldest first, as the store lists them. */
private class FakeBlockedSenders(
    vararg initial: Pair<Long, List<BlockedSenderInfo>>,
) : AccountSettingsCore by FakeSettings() {
    val lists = initial.associate { (id, list) -> id to list.toMutableList() }.toMutableMap()
    val unblocked = mutableListOf<Pair<Long, String>>()
    val unreadable = mutableSetOf<Long>()
    var unblockFails = false
    var blockAgainFails = false

    /** When set, an unblock waits for it. */
    var gate: CompletableDeferred<Unit>? = null

    override suspend fun listBlockedSenders(accountId: Long): List<BlockedSenderInfo> {
        if (accountId in unreadable) throw BlockFailure.Storage()
        return lists[accountId].orEmpty().sortedBy { it.createdAt }
    }

    override suspend fun unblockSender(
        accountId: Long,
        kind: BlockedSenderKind,
        value: String,
    ) {
        gate?.await()
        if (unblockFails) throw BlockFailure.Storage()
        unblocked += accountId to value
        lists[accountId]?.removeAll { it.kind == kind && it.value == value }
    }

    /** Blocks on the same lists; the core stamps an entry blocked again with the time now. */
    val mailbox =
        object : MailboxCore by FakeMailbox() {
            override suspend fun blockAgain(
                accountId: Long,
                entry: BlockedSenderInfo,
            ) {
                if (blockAgainFails) throw BlockFailure.Storage()
                lists.getValue(accountId) += entry.copy(createdAt = BLOCKED_AGAIN_AT)
            }
        }
}

private const val BLOCKED_AGAIN_AT = 9L

private fun address(
    value: String,
    at: Long,
) = BlockedSenderInfo(BlockedSenderKind.ADDRESS, value, value, at)

private val ANN = address("ann@example.org", 1)
private val SHOP = BlockedSenderInfo(BlockedSenderKind.DOMAIN, "shop.example", "shop.example", 2)
private val BOOKS = BlockedSenderInfo(BlockedSenderKind.DOMAIN, "xn--bcher-kva.example", "bücher.example", 3)

private val WORK = BlockedSendersAccount(7, "me@example.com", 1)
private val HOME = BlockedSendersAccount(8, "me@example.org", 2)

private const val EXPLAIN = "Mail from blocked senders goes to the Trash without a notification."

/** #3025: every account's blocked senders, newest first, unblocked with Undo. */
@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class BlockedSendersTest {
    @get:Rule
    val compose = createComposeRule()

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    private fun viewModel(
        core: FakeBlockedSenders,
        accounts: List<BlockedSendersAccount> = listOf(WORK),
    ) = BlockedSendersViewModel(core, core.mailbox).apply {
        clock = { 0L }
        setAccounts(accounts)
    }

    private fun BlockedSendersViewModel.entries(accountId: Long = WORK.id) =
        state.value.sections
            .single { it.account.id == accountId }
            .entries

    private fun BlockedSendersViewModel.offer() = state.value.undo ?: error("no Undo on offer")

    private fun show(vm: BlockedSendersViewModel) =
        compose.setContent {
            MailcraneTheme {
                val state by vm.state.collectAsStateWithLifecycle()
                BlockedSendersContent(state, onBack = {}, vm::unblock, vm::undo, vm::undoOver)
            }
        }

    @Test
    fun eachAccountListsItsOwnNewestFirst() {
        val core = FakeBlockedSenders(WORK.id to listOf(ANN, SHOP, BOOKS), HOME.id to listOf(ANN))
        val vm = viewModel(core, listOf(WORK, HOME))
        assertEquals(listOf(BOOKS, SHOP, ANN), vm.entries())
        assertEquals(listOf(ANN), vm.entries(HOME.id))
    }

    @Test
    fun unblockRemovesTheEntryAndUndoBlocksItAgain() {
        val core = FakeBlockedSenders(WORK.id to listOf(ANN, SHOP, BOOKS), HOME.id to listOf(SHOP))
        val vm = viewModel(core, listOf(WORK, HOME))
        vm.unblock(WORK.id, SHOP)
        assertEquals(listOf(WORK.id to SHOP.value), core.unblocked)
        assertEquals(listOf(BOOKS, ANN), vm.entries())
        assertEquals("the other account's stays", listOf(SHOP), vm.entries(HOME.id))
        val offer = vm.offer()
        vm.undo(offer)
        vm.undo(offer)
        val again = SHOP.copy(createdAt = BLOCKED_AGAIN_AT)
        assertEquals("once, as the newest", listOf(again, BOOKS, ANN), vm.entries())
        assertNull(vm.state.value.undo)
    }

    @Test
    fun aFailedUnblockKeepsTheEntryAndSaysSo() {
        val core = FakeBlockedSenders(WORK.id to listOf(ANN)).apply { unblockFails = true }
        val vm = viewModel(core)
        vm.unblock(WORK.id, ANN)
        assertEquals(listOf(ANN), vm.entries())
        assertEquals(ANN.display, vm.state.value.unblockFailed)
        assertNull(vm.state.value.undo)
    }

    @Test
    fun aFailedUndoSaysSo() {
        val core = FakeBlockedSenders(WORK.id to listOf(ANN)).apply { blockAgainFails = true }
        val vm = viewModel(core)
        vm.unblock(WORK.id, ANN)
        vm.undo(vm.offer())
        assertEquals(ANN.display, vm.state.value.undoFailed)
    }

    @Test
    fun aSecondTapWhileUnblockingDoesNothing() {
        val core = FakeBlockedSenders(WORK.id to listOf(ANN)).apply { gate = CompletableDeferred() }
        val vm = viewModel(core)
        vm.unblock(WORK.id, ANN)
        vm.unblock(WORK.id, ANN)
        core.gate?.complete(Unit)
        assertEquals(listOf(WORK.id to ANN.value), core.unblocked)
    }

    @Test
    fun aRemovedAccountsSectionAndUndoGoWithIt() {
        val vm = viewModel(FakeBlockedSenders(WORK.id to listOf(ANN), HOME.id to listOf(SHOP)), listOf(WORK, HOME))
        vm.unblock(WORK.id, ANN)
        vm.setAccounts(listOf(HOME))
        assertEquals(
            listOf(HOME),
            vm.state.value.sections
                .map { it.account },
        )
        assertNull(vm.state.value.undo)
    }

    @Test
    fun withNobodyBlockedThePageSaysWhatBlockingDoes() {
        show(viewModel(FakeBlockedSenders(), listOf(WORK, HOME)))
        compose.onNodeWithText(EXPLAIN).assertIsDisplayed()
        compose.onAllNodesWithText(HOME.email).assertCountEquals(0)
    }

    @Test
    fun anUnreadableAccountSaysSoBesideTheOthers() {
        val core = FakeBlockedSenders(WORK.id to listOf(ANN)).apply { unreadable += HOME.id }
        show(viewModel(core, listOf(WORK, HOME)))
        compose.onNodeWithText(ANN.display, substring = true).assertIsDisplayed()
        compose.onNodeWithText("Couldn’t read the blocked senders.").assertIsDisplayed()
    }

    @Test
    fun oneAccountIsNotNamed() {
        show(viewModel(FakeBlockedSenders(WORK.id to listOf(ANN))))
        compose.onAllNodesWithText(WORK.email).assertCountEquals(0)
    }

    @Test
    fun severalAccountsAreNamed() {
        show(viewModel(FakeBlockedSenders(WORK.id to listOf(ANN)), listOf(WORK, HOME)))
        compose.onNodeWithText(WORK.email).assertIsDisplayed()
        compose.onNodeWithText(HOME.email).assertIsDisplayed()
        compose.onNodeWithText("No blocked senders").assertIsDisplayed()
    }

    /** An international domain is shown in its letters; TalkBack also says it as mail carries it. */
    @Test
    fun unblockAndItsUndoWorkFromTheRow() {
        val core = FakeBlockedSenders(WORK.id to listOf(BOOKS))
        val vm = BlockedSendersViewModel(core, core.mailbox).apply { setAccounts(listOf(WORK)) }
        show(vm)
        compose
            .onNodeWithContentDescription("Unblock bücher.example, written xn--bcher-kva.example")
            .assertHeightIsAtLeast(48.dp)
            .assertWidthIsAtLeast(48.dp)
            .performClick()
        compose.waitForIdle()
        assertTrue(vm.entries().isEmpty())
        compose.onNodeWithText("Undo").performClick()
        compose.waitForIdle()
        assertEquals(listOf(BOOKS.copy(createdAt = BLOCKED_AGAIN_AT)), vm.entries())
    }
}
