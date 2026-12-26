package app.mailcrane.ui.account

import app.mailcrane.core.AccountRemoval
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.AccountsChanged
import app.mailcrane.core.ConnectionSecurity
import app.mailcrane.core.MailServer
import app.mailcrane.core.MailcraneCore
import app.mailcrane.core.ManualAccountConfig
import app.mailcrane.core.RemoveAccountFailure
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.core.SyncFailure
import app.mailcrane.core.UNIFIED_FOLDER_ID
import app.mailcrane.notify.AccountChannels
import app.mailcrane.settings.AppSettings
import app.mailcrane.settings.FakeAppSettings
import app.mailcrane.settings.StartView
import app.mailcrane.widget.WidgetRefresh
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

private class FakeAccounts(
    var accounts: MutableList<AccountSummary>,
) : MailcraneCore {
    var failRemove = false

    override fun hello(): String = ""

    override fun defaultPort(
        protocol: MailServer,
        security: ConnectionSecurity,
    ): Int = 0

    override suspend fun addAccountManual(
        config: ManualAccountConfig,
        password: String,
    ): Long = 0

    /** When set, reading the accounts fails, as an unreadable database would (#792). */
    var listFailure: SyncFailure? = null

    /** The next this many reads fail (#838). */
    var failingReads = 0

    override suspend fun listAccounts(): List<AccountSummary> {
        listFailure?.let { throw it }
        if (failingReads > 0) {
            failingReads--
            throw SyncFailure.Failed(SyncErrorKind.BUSY)
        }
        return accounts.toList()
    }

    /** The accounts removed, in order, through [removal]. */
    val removed = mutableListOf<Long>()

    /** Removes through the engine, as the app does (#1452). */
    val removal =
        AccountRemoval { accountId ->
            if (failRemove) throw RemoveAccountFailure.Storage()
            removed += accountId
            accounts.removeAll { it.id == accountId }
        }
}

/** Counts the times live updates were told the accounts changed (#1422). */
private class CountChanges : AccountsChanged {
    var calls = 0

    override fun accountsChanged() {
        calls++
    }
}

/** Records the live-account sets a removal pruned against (#1324, #1439). */
private class RecordPrunes : AccountChannels {
    val pruned = mutableListOf<Set<Long>>()

    override suspend fun prune(liveAccountIds: Set<Long>) {
        pruned += liveAccountIds
    }
}

/** Counts the widget redraws (#1324). */
private class CountRefreshes : WidgetRefresh {
    var calls = 0

    override suspend fun refresh() {
        calls++
    }
}

private fun accountsVm(
    core: FakeAccounts,
    settings: AppSettings,
    changes: AccountsChanged = CountChanges(),
    channels: AccountChannels = RecordPrunes(),
    widgets: WidgetRefresh = CountRefreshes(),
) = AccountsViewModel(core, settings, core.removal, changes, channels, widgets)

@OptIn(ExperimentalCoroutinesApi::class)
class AccountsViewModelTest {
    @Before
    fun setUp() {
        Dispatchers.setMain(UnconfinedTestDispatcher())
    }

    @After
    fun tearDown() {
        Dispatchers.resetMain()
    }

    private fun acct(id: Long) = AccountSummary(id, "a$id@example.org", "A$id")

    @Test
    fun theLastAccountIsOpenedAgain() =
        runTest {
            val settings = FakeAppSettings().apply { setLastAccountId(2) }
            val vm = accountsVm(FakeAccounts(mutableListOf(acct(1), acct(2))), settings)
            assertEquals(2L, vm.state.value.currentId)
            vm.select(1)
            assertEquals(1L, vm.state.value.currentId)
            assertEquals(1L, settings.lastAccountId.value)
            vm.select(99)
            assertEquals("unknown accounts are ignored", 1L, vm.state.value.currentId)
        }

    @Test
    fun withoutAMemoryTheFirstAccountOpens() =
        runTest {
            val vm = accountsVm(FakeAccounts(mutableListOf(acct(3), acct(4))), FakeAppSettings())
            assertEquals(3L, vm.state.value.currentId)
            val empty = accountsVm(FakeAccounts(mutableListOf()), FakeAppSettings())
            assertEquals(emptyList<AccountSummary>(), empty.state.value.accounts)
            assertEquals(null, empty.state.value.currentId)
        }

    @Test
    fun aFailedAccountReadAtStartNeverLooksLikeNoAccounts() =
        runTest {
            // #792: the first-run screen (accounts empty) must not show for a read that failed.
            val core = FakeAccounts(mutableListOf(acct(1)))
            core.listFailure = SyncFailure.Failed(SyncErrorKind.STORAGE)
            val vm = accountsVm(core, FakeAppSettings())
            assertTrue(vm.state.value.loadFailed)
            assertEquals("unknown, not empty", null, vm.state.value.accounts)
            core.listFailure = null
            vm.retryStart()
            assertFalse(vm.state.value.loadFailed)
            assertEquals(1L, vm.state.value.currentId)
        }

    @Test
    fun aRemovedAccountNeverStaysOnScreenWhenTheReReadFails() =
        runTest {
            // #808 review: removed, then the re-read fails: the account is gone from what's shown anyway.
            val core = FakeAccounts(mutableListOf(acct(1), acct(2)))
            val vm = accountsVm(core, FakeAppSettings())
            vm.select(1)
            core.listFailure = SyncFailure.Failed(SyncErrorKind.STORAGE)
            vm.remove(1)
            assertEquals(
                listOf(2L),
                vm.state.value.accounts
                    ?.map { it.id },
            )
            assertEquals(2L, vm.state.value.currentId)
        }

    @Test
    fun aFailedReadAfterAddingIsTriedOnceMoreThenSaid() =
        runTest {
            // #838: never "nothing was saved". One failure: the retry shows the new account.
            val core = FakeAccounts(mutableListOf(acct(1)))
            val vm = accountsVm(core, FakeAppSettings())
            core.accounts += acct(2)
            core.failingReads = 1
            vm.added(2)
            assertEquals(2L, vm.state.value.currentId)
            // Two failures: the start-failure state, with Try again.
            core.accounts += acct(3)
            core.failingReads = 2
            vm.added(3)
            assertTrue(vm.state.value.loadFailed)
            assertEquals(null, vm.state.value.accounts)
            vm.retryStart()
            assertFalse(vm.state.value.loadFailed)
            val after = vm.state.value.accounts
            assertEquals(3, after?.size)
            // Try again opens the account just added, not the last one used (#838 review).
            assertEquals(3L, vm.state.value.currentId)
        }

    @Test
    fun addingOpensTheNewAccountAndRemovingFallsBack() =
        runTest {
            val core = FakeAccounts(mutableListOf(acct(1)))
            val vm = accountsVm(core, FakeAppSettings())
            core.accounts.add(acct(5))
            vm.added(5)
            assertEquals(5L, vm.state.value.currentId)
            vm.remove(5)
            assertEquals(1L, vm.state.value.currentId)
            assertEquals(
                listOf(1L),
                vm.state.value.accounts
                    ?.map { it.id },
            )
            core.failRemove = true
            vm.remove(1)
            assertTrue(vm.state.value.removeFailed)
            assertEquals(1L, vm.state.value.currentId)
        }

    @Test
    fun addingAndRemovingTellLiveUpdatesButAFailedRemovalDoesNot() =
        runTest {
            // #1422: live updates start for an added account, and stop for a removed one, without a relaunch.
            val core = FakeAccounts(mutableListOf(acct(1)))
            val changes = CountChanges()
            val vm = accountsVm(core, FakeAppSettings(), changes)
            assertEquals("not at start: the lifecycle starts them", 0, changes.calls)
            core.accounts.add(acct(2))
            vm.added(2)
            assertEquals(1, changes.calls)
            vm.remove(2)
            assertEquals(listOf(2L), core.removed)
            assertEquals(2, changes.calls)
            core.failRemove = true
            vm.remove(1)
            assertTrue(vm.state.value.removeFailed)
            assertEquals("a failed removal changed nothing", 2, changes.calls)
            assertEquals(listOf(2L), core.removed)
        }

    @Test
    fun anAccountAddedWhileTheReadFailedGetsLiveUpdatesOnTryAgain() =
        runTest {
            val core = FakeAccounts(mutableListOf(acct(1)))
            val changes = CountChanges()
            val vm = accountsVm(core, FakeAppSettings(), changes)
            core.accounts += acct(2)
            core.failingReads = 2
            vm.added(2)
            assertEquals(0, changes.calls)
            vm.retryStart()
            assertEquals(2L, vm.state.value.currentId)
            assertEquals(1, changes.calls)
        }

    // M4-16: "Open the app on".

    @Test
    fun lastUsedIsTheDefaultAndBringsBackTheUnifiedInbox() =
        runTest {
            val settings = FakeAppSettings().apply { setLastAccountId(2) }
            val vm = accountsVm(FakeAccounts(mutableListOf(acct(1), acct(2))), settings)
            assertEquals(2L, vm.state.value.currentId)
            assertFalse(vm.state.value.startInUnified)

            settings.setLastFolderId(UNIFIED_FOLDER_ID)
            val again = accountsVm(FakeAccounts(mutableListOf(acct(1), acct(2))), settings)
            assertEquals(2L, again.state.value.currentId)
            assertTrue(again.state.value.startInUnified)
            again.startShown()
            assertFalse("only at start", again.state.value.startInUnified)
        }

    @Test
    fun theUnifiedInboxChoiceOpensIt() =
        runTest {
            val settings = FakeAppSettings().apply { start.value = StartView.Unified }
            val vm = accountsVm(FakeAccounts(mutableListOf(acct(1), acct(2))), settings)
            assertTrue(vm.state.value.startInUnified)
        }

    @Test
    fun aChosenAccountOpensWhateverWasShownLast() =
        runTest {
            val settings =
                FakeAppSettings().apply {
                    start.value = StartView.Account(1)
                    setLastAccountId(2)
                    setLastFolderId(UNIFIED_FOLDER_ID)
                }
            val vm = accountsVm(FakeAccounts(mutableListOf(acct(1), acct(2))), settings)
            assertEquals(1L, vm.state.value.currentId)
            assertFalse(vm.state.value.startInUnified)
        }

    @Test
    fun aRemovedChosenAccountFallsBackToTheFirstAndLastUsed() =
        runTest {
            val settings = FakeAppSettings().apply { start.value = StartView.Account(9) }
            val vm = accountsVm(FakeAccounts(mutableListOf(acct(3), acct(4))), settings)
            assertEquals(3L, vm.state.value.currentId)
            assertEquals(StartView.Last, settings.start.value)
        }

    @Test
    fun removingTheChosenAccountResetsTheSetting() =
        runTest {
            val settings = FakeAppSettings().apply { start.value = StartView.Account(4) }
            val vm = accountsVm(FakeAccounts(mutableListOf(acct(3), acct(4))), settings)
            assertEquals(4L, vm.state.value.currentId)
            vm.remove(4)
            assertEquals(3L, vm.state.value.currentId)
            assertEquals(StartView.Last, settings.start.value)
        }

    @Test
    fun theShownFolderIsRemembered() =
        runTest {
            val settings = FakeAppSettings()
            val vm = accountsVm(FakeAccounts(mutableListOf(acct(1))), settings)
            vm.folderShown(UNIFIED_FOLDER_ID)
            assertEquals(UNIFIED_FOLDER_ID, settings.lastFolder.value)
        }

    @Test
    fun startChoiceCoversEveryCase() {
        val ids = listOf(1L, 2L)
        // Last used: the folder shown last, in the account shown last (#373).
        assertEquals(StartChoice(2, unified = false, folderId = 7), startChoice(StartView.Last, ids, 2, 7))
        assertEquals(StartChoice(2, unified = false), startChoice(StartView.Last, ids, 2, 0))
        // The account shown last is gone: All inboxes (#373, lead's decision).
        assertEquals(StartChoice(1, unified = true), startChoice(StartView.Last, ids, 99, 7))
        // Nothing shown yet (a new install): the first account.
        assertEquals(StartChoice(1, unified = false), startChoice(StartView.Last, ids, 0, 0))
        assertEquals(StartChoice(2, unified = true), startChoice(StartView.Last, ids, 2, UNIFIED_FOLDER_ID))
        assertEquals(StartChoice(2, unified = true), startChoice(StartView.Unified, ids, 2, 7))
        assertEquals(StartChoice(1, unified = false), startChoice(StartView.Account(1), ids, 2, UNIFIED_FOLDER_ID))
        assertEquals(StartChoice(1, false, resetToLast = true), startChoice(StartView.Account(5), ids, 2, 7))
        assertEquals(StartChoice(null, false, resetToLast = true), startChoice(StartView.Unified, emptyList(), 0, 0))
        // One account: no Unified Inbox, whatever was chosen or shown last.
        assertEquals(StartChoice(1, false, resetToLast = true), startChoice(StartView.Unified, listOf(1L), 1, 7))
        assertEquals(StartChoice(1, unified = false), startChoice(StartView.Last, listOf(1L), 1, UNIFIED_FOLDER_ID))
        assertEquals(StartChoice(1, unified = false), startChoice(StartView.Last, listOf(1L), 99, 7))
    }

    @Test
    fun aColdStartReopensTheFolderShownLastFromSettings() =
        runTest {
            // #373: only what settings kept (no saved UI state), as after a reboot or a swipe from Recents.
            val settings =
                FakeAppSettings().apply {
                    lastAccount.value = 2
                    lastFolder.value = 7
                }
            val vm = accountsVm(FakeAccounts(mutableListOf(acct(1), acct(2))), settings)
            assertEquals(2L, vm.state.value.currentId)
            assertEquals(7L, vm.state.value.startFolderId)
            assertFalse(vm.state.value.startInUnified)
            vm.startShown()
            assertEquals(null, vm.state.value.startFolderId)
        }

    @Test
    fun openingAnotherAccountsFolderSelectsTheAccountWithThatStartFolder() =
        runTest {
            // #1856 item 2: "Go to" on account 2's moved message, shown in account 1's mailbox.
            val settings = FakeAppSettings().apply { lastAccount.value = 1 }
            val vm = accountsVm(FakeAccounts(mutableListOf(acct(1), acct(2))), settings)
            assertEquals(1L, vm.state.value.currentId)
            vm.openFolder(2, 21)
            assertEquals(2L, vm.state.value.currentId)
            assertEquals(21L, vm.state.value.startFolderId)
            assertEquals(2L, settings.lastAccountId.value)
            // Shown once: the next switch opens an inbox as usual.
            vm.startShown()
            assertEquals(null, vm.state.value.startFolderId)
        }

    @Test
    fun openingAFolderOfAnUnknownAccountChangesNothing() =
        runTest {
            val settings = FakeAppSettings().apply { lastAccount.value = 1 }
            val vm = accountsVm(FakeAccounts(mutableListOf(acct(1), acct(2))), settings)
            vm.openFolder(9, 21)
            assertEquals(1L, vm.state.value.currentId)
            assertEquals(null, vm.state.value.startFolderId)
        }

    @Test
    fun aColdStartAfterTheLastAccountWentOpensAllInboxes() =
        runTest {
            val settings =
                FakeAppSettings().apply {
                    lastAccount.value = 9
                    lastFolder.value = 7
                }
            val vm = accountsVm(FakeAccounts(mutableListOf(acct(1), acct(2))), settings)
            assertTrue(vm.state.value.startInUnified)
            assertEquals(null, vm.state.value.startFolderId)
        }

    @Test
    fun switchingAccountsDropsTheStartFolder() =
        runTest {
            val settings =
                FakeAppSettings().apply {
                    lastAccount.value = 2
                    lastFolder.value = 7
                }
            val vm = accountsVm(FakeAccounts(mutableListOf(acct(1), acct(2))), settings)
            vm.select(1)
            assertEquals(null, vm.state.value.startFolderId)
        }

    @Test
    fun withOneAccountTheUnifiedChoiceFallsBackToLastUsed() =
        runTest {
            val settings = FakeAppSettings().apply { start.value = StartView.Unified }
            val vm = accountsVm(FakeAccounts(mutableListOf(acct(1))), settings)
            assertFalse(vm.state.value.startInUnified)
            assertEquals(StartView.Last, settings.start.value)
        }

    @Test
    fun removingTheSecondAccountResetsTheUnifiedChoice() =
        runTest {
            val settings = FakeAppSettings().apply { start.value = StartView.Unified }
            val vm = accountsVm(FakeAccounts(mutableListOf(acct(1), acct(2))), settings)
            vm.remove(2)
            assertEquals(StartView.Last, settings.start.value)
        }

    // #1324, #1439: a removal takes the account's notifications, channel and widget rows away.

    @Test
    fun aRemovalPrunesAgainstTheReReadListAndRedrawsTheWidgetOnce() =
        runTest {
            val core = FakeAccounts(mutableListOf(acct(1), acct(2), acct(3)))
            val channels = RecordPrunes()
            val widgets = CountRefreshes()
            val vm = accountsVm(core, FakeAppSettings(), channels = channels, widgets = widgets)
            assertEquals("nothing at start: the app does that", emptyList<Set<Long>>(), channels.pruned)
            vm.remove(2)
            assertEquals(listOf(setOf(1L, 3L)), channels.pruned)
            assertEquals(core.accounts.map { it.id }.toSet(), channels.pruned.single())
            assertEquals(1, widgets.calls)
        }

    @Test
    fun removingTheLastAccountPrunesEveryAccount() =
        runTest {
            val core = FakeAccounts(mutableListOf(acct(4)))
            val channels = RecordPrunes()
            val widgets = CountRefreshes()
            val vm = accountsVm(core, FakeAppSettings(), channels = channels, widgets = widgets)
            vm.remove(4)
            assertEquals(listOf(emptySet<Long>()), channels.pruned)
            assertEquals(1, widgets.calls)
            assertEquals(null, vm.state.value.currentId)
        }

    @Test
    fun aFailedRemovalPrunesNothingAndLeavesTheWidget() =
        runTest {
            val core = FakeAccounts(mutableListOf(acct(1), acct(2)))
            core.failRemove = true
            val channels = RecordPrunes()
            val widgets = CountRefreshes()
            val vm = accountsVm(core, FakeAppSettings(), channels = channels, widgets = widgets)
            vm.remove(2)
            assertTrue(vm.state.value.removeFailed)
            assertEquals(emptyList<Set<Long>>(), channels.pruned)
            assertEquals(0, widgets.calls)
        }

    @Test
    fun aFailedReReadAfterARemovalPrunesNothing() =
        runTest {
            // A failed read is not an empty list: pruning against it would take every account's away.
            val core = FakeAccounts(mutableListOf(acct(1), acct(2)))
            val channels = RecordPrunes()
            val widgets = CountRefreshes()
            val vm = accountsVm(core, FakeAppSettings(), channels = channels, widgets = widgets)
            core.listFailure = SyncFailure.Failed(SyncErrorKind.STORAGE)
            vm.remove(2)
            assertEquals(listOf(2L), core.removed)
            assertEquals(emptyList<Set<Long>>(), channels.pruned)
            assertEquals(0, widgets.calls)
            val shown = vm.state.value.accounts
            assertEquals(listOf(1L), shown?.map { it.id })
        }

    @Test
    fun aFailedRemovalWithAFailedReReadKeepsTheAccountShown() =
        runTest {
            // #1594 self-review: an account whose removal failed is still on the device.
            val core = FakeAccounts(mutableListOf(acct(1), acct(2)))
            val vm = accountsVm(core, FakeAppSettings())
            core.failRemove = true
            core.listFailure = SyncFailure.Failed(SyncErrorKind.STORAGE)
            vm.remove(2)
            assertTrue(vm.state.value.removeFailed)
            val shown = vm.state.value.accounts
            assertEquals(listOf(1L, 2L), shown?.map { it.id })
        }
}
