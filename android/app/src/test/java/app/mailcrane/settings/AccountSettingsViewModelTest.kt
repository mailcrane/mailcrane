package app.mailcrane.settings

import app.mailcrane.core.AccountDetails
import app.mailcrane.core.AccountDetailsCore
import app.mailcrane.core.AccountProtocol
import app.mailcrane.core.AccountSettingsCore
import app.mailcrane.core.AccountSignature
import app.mailcrane.core.ConnectionSecurity
import app.mailcrane.core.OutboxFailure
import app.mailcrane.core.ReceiptPolicy
import app.mailcrane.core.RuleActionInfo
import app.mailcrane.core.RuleConditionInfo
import app.mailcrane.core.RuleInfo
import app.mailcrane.core.RuleInput
import app.mailcrane.core.RulesCore
import app.mailcrane.core.RulesFailure
import app.mailcrane.core.SaveSentSetting
import app.mailcrane.core.ServerConfig
import app.mailcrane.core.SettingsFailure
import app.mailcrane.core.SignInKind
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.core.SyncFailure
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

internal class FakeSettings : AccountSettingsCore {
    var stored = AccountSignature("Ann", true)
    var failure: SettingsFailure? = null

    /** Thrown when the settings are read, as a failed database would. */
    var readFailure: SettingsFailure? = null

    override suspend fun getSignature(accountId: Long): AccountSignature {
        readFailure?.let { throw it }
        return stored
    }

    override suspend fun setSignature(
        accountId: Long,
        signature: AccountSignature,
    ) {
        failure?.let { throw it }
        stored = signature
    }

    var saveSent = SaveSentSetting.AUTOMATIC
    var saveSentFailure: SettingsFailure? = null

    override suspend fun getSaveSent(accountId: Long) = saveSent

    override suspend fun setSaveSent(
        accountId: Long,
        setting: SaveSentSetting,
    ) {
        saveSentFailure?.let { throw it }
        saveSent = setting
    }

    /** "Read receipts" (#264). */
    var receiptPolicy = ReceiptPolicy.ASK
    var receiptPolicyFailure: SettingsFailure? = null
    val receiptPolicySaves = mutableListOf<ReceiptPolicy>()

    override suspend fun getReadReceiptPolicy(accountId: Long): ReceiptPolicy {
        readFailure?.let { throw it }
        return receiptPolicy
    }

    override suspend fun setReadReceiptPolicy(
        accountId: Long,
        policy: ReceiptPolicy,
    ) {
        receiptPolicySaves += policy
        receiptPolicyFailure?.let { throw it }
        receiptPolicy = policy
    }

    var color: Int? = null
    var colorFailure: SettingsFailure? = null

    override suspend fun getAccountColor(accountId: Long) = color

    override suspend fun setAccountColor(
        accountId: Long,
        color: Int?,
    ) {
        colorFailure?.let { throw it }
        this.color = color
    }

    override fun automaticAccountColor(accountId: Long) = 3

    var authservId: String? = null
    var authservFailure: SettingsFailure? = null

    override suspend fun getProviderAuthservId(accountId: Long) = authservId

    override suspend fun setProviderAuthservId(
        accountId: Long,
        value: String,
    ): String? {
        authservFailure?.let { throw it }
        // Like the core: trimmed and lowercased, empty clears, a space is refused.
        val cleaned = value.trim().lowercase().ifEmpty { null }
        if (cleaned?.contains(' ') == true) throw SettingsFailure.InvalidAuthservId()
        authservId = cleaned
        return cleaned
    }

    var displayName = "Ann"
    var nameFailure: SettingsFailure? = null
    val namesSavedFor = mutableListOf<Long>()

    /** When set, a name save waits for it, as a slow database would. */
    var nameGate: CompletableDeferred<Unit>? = null

    override suspend fun setDisplayName(
        accountId: Long,
        name: String,
    ): String {
        nameGate?.await()
        nameFailure?.let { throw it }
        // Like the core (#1284): trimmed, and a control character or more than 256 characters is refused.
        val cleaned = name.trim()
        if (cleaned.any { it.isISOControl() }) throw SettingsFailure.InvalidName()
        if (cleaned.codePointCount(0, cleaned.length) > 256) throw SettingsFailure.NameTooLong()
        namesSavedFor += accountId
        displayName = cleaned
        return cleaned
    }
}

@OptIn(ExperimentalCoroutinesApi::class)
class AccountSettingsViewModelTest {
    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    @Test
    fun loadsEditsAndSavesTheSignature() {
        val core = FakeSettings()
        val vm = AccountSettingsViewModel(core, 1)
        assertEquals("Ann", vm.state.value.text)
        assertFalse(vm.state.value.dirty)

        vm.onTextChange("Ann\nExample Ltd")
        vm.onEnabledChange(false)
        assertTrue(vm.state.value.dirty)
        vm.save()
        assertEquals(AccountSignature("Ann\nExample Ltd", false), core.stored)
        assertEquals(SaveStatus.SAVED, vm.state.value.status)
        assertFalse(vm.state.value.dirty)
    }

    /** #1284: the name is saved trimmed for this account, and the page is told so it reloads the account. */
    @Test
    fun savesTheNameAndSaysSo() {
        val core = FakeSettings()
        val vm = AccountSettingsViewModel(core, 3)
        var told = 0
        vm.saveDisplayName("  Ann Example  ") { told++ }
        assertEquals("Ann Example", core.displayName)
        assertEquals(listOf(3L), core.namesSavedFor)
        assertEquals("Ann Example", vm.state.value.savedName)
        assertEquals(null, vm.state.value.nameError)
        assertEquals(1, told)
    }

    /** #1284: each refusal has its own message, nothing is saved, and the dialog isn't closed. */
    @Test
    fun aRefusedNameSaysWhyAndChangesNothing() {
        val core = FakeSettings()
        val vm = AccountSettingsViewModel(core, 3)
        var told = 0
        vm.saveDisplayName("Ann\u0007") { told++ }
        assertEquals(NameError.INVALID_CHARACTERS, vm.state.value.nameError)
        vm.saveDisplayName("x".repeat(257)) { told++ }
        assertEquals(NameError.TOO_LONG, vm.state.value.nameError)
        core.nameFailure = SettingsFailure.Storage()
        vm.saveDisplayName("Ann Example") { told++ }
        assertEquals(NameError.FAILED, vm.state.value.nameError)
        assertEquals("Ann", core.displayName)
        assertEquals(null, vm.state.value.savedName)
        assertEquals(0, told)
        // Typing again, or closing the dialog, clears it.
        vm.clearNameError()
        assertEquals(null, vm.state.value.nameError)
    }

    /**
     * #1777 review: a save that comes back after its dialog was cancelled and the dialog opened again neither closes
     * the new one nor shows its refusal there, and Save can't send a second one meanwhile.
     */
    @Test
    fun aNameSaveThatFinishesLateLeavesTheNextDialogAlone() {
        val core = FakeSettings()
        val vm = AccountSettingsViewModel(core, 3)
        var told = 0
        vm.openNameDialog()
        core.nameGate = CompletableDeferred()
        vm.saveDisplayName("Ann\tB") { told++ }
        assertTrue(vm.state.value.savingName)
        // A second tap while it runs sends nothing.
        vm.saveDisplayName("Ann B") { told++ }
        // Cancel, then open the dialog again.
        vm.closeNameDialog()
        vm.openNameDialog()
        core.nameGate?.complete(Unit)
        assertEquals(null, vm.state.value.nameError)
        assertFalse(vm.state.value.savingName)
        assertTrue(vm.state.value.nameDialogOpen)
        assertEquals(emptyList<Long>(), core.namesSavedFor)

        core.nameGate = CompletableDeferred()
        vm.saveDisplayName("Ann B") { told++ }
        vm.closeNameDialog()
        vm.openNameDialog()
        core.nameGate?.complete(Unit)
        // Saved and announced, but the dialog now showing stays open.
        assertEquals("Ann B", vm.state.value.savedName)
        assertEquals(1, told)
        assertTrue(vm.state.value.nameDialogOpen)

        // In the same dialog, a save closes it.
        vm.saveDisplayName("Ann C") { told++ }
        assertEquals(2, told)
        assertFalse(vm.state.value.nameDialogOpen)
    }

    /**
     * #1777 review: whether the name dialog is open lives in the view model, so a save that finishes while the
     * screen is rebuilt (a rotation: the view model stays, the composition doesn't) closes the dialog it came from.
     */
    @Test
    fun aNameSaveThatFinishesAfterARotationClosesItsDialog() {
        val core = FakeSettings()
        val vm = AccountSettingsViewModel(core, 3)
        vm.openNameDialog()
        core.nameGate = CompletableDeferred()
        vm.saveDisplayName("Ann B")
        // The rebuilt screen reads the same view model: still open while the save runs.
        assertTrue(vm.state.value.nameDialogOpen)
        core.nameGate?.complete(Unit)
        assertFalse(vm.state.value.nameDialogOpen)
        assertEquals("Ann B", vm.state.value.savedName)
    }

    @Test
    fun aTooLongSignatureIsReportedAndKeptForEditing() {
        val core = FakeSettings().apply { failure = SettingsFailure.TooLong() }
        val vm = AccountSettingsViewModel(core, 1)
        vm.onTextChange("x".repeat(20))
        vm.save()
        assertEquals(SaveStatus.TOO_LONG, vm.state.value.status)
        assertTrue(vm.state.value.dirty)
        assertEquals(AccountSignature("Ann", true), core.stored)
    }

    @Test
    fun theSaveSentChoiceSavesAtOnceAndRevertsOnFailure() {
        val core = FakeSettings()
        val vm = AccountSettingsViewModel(core, 1)
        assertEquals(SaveSentSetting.AUTOMATIC, vm.state.value.saveSent)
        vm.onSaveSentChange(SaveSentSetting.OFF)
        assertEquals(SaveSentSetting.OFF, core.saveSent)
        assertEquals(SaveSentSetting.OFF, vm.state.value.saveSent)

        core.saveSentFailure = SettingsFailure.Storage()
        vm.onSaveSentChange(SaveSentSetting.ON)
        assertEquals(SaveSentSetting.OFF, vm.state.value.saveSent)
    }

    @Test
    fun choosesAndResetsTheAccountColourAndTellsTheLists() {
        val core = FakeSettings()
        val vm = AccountSettingsViewModel(core, 1)
        assertEquals(AccountColorState(chosen = null, automatic = 3), vm.state.value.color)
        assertEquals(
            3,
            vm.state.value.color
                ?.shown,
        )
        var refreshed = 0
        vm.onColorChange(5) { refreshed++ }
        assertEquals(5, core.color)
        assertEquals(
            5,
            vm.state.value.color
                ?.shown,
        )
        assertEquals(1, refreshed)
        vm.onColorChange(5) { refreshed++ }
        assertEquals("choosing the same colour again saves nothing", 1, refreshed)
        vm.onColorChange(null) { refreshed++ }
        assertEquals(null, core.color)
        assertEquals(
            3,
            vm.state.value.color
                ?.shown,
        )
        assertEquals(2, refreshed)
    }

    @Test
    fun aFailedColourSaveGoesBackAndTellsNoOne() {
        val core = FakeSettings().apply { color = 1 }
        val vm = AccountSettingsViewModel(core, 1)
        core.colorFailure = SettingsFailure.Storage()
        var refreshed = false
        vm.onColorChange(6) { refreshed = true }
        assertEquals(
            1,
            vm.state.value.color
                ?.chosen,
        )
        assertFalse(refreshed)
    }

    @Test
    fun theAccountPageReadsTheDetailsAndCountsTheRulesItsRulesPageLists() {
        // #775: this account's rules and the ones for every account, not another account's.
        val rules = PageRules(listOf(rule(1, null), rule(2, 7), rule(3, 8)))
        val details = PageDetails(IMAP_DETAILS)
        val vm = AccountPageViewModel(details, rules, 7)
        vm.refresh()
        assertEquals(IMAP_DETAILS, vm.state.value.details)
        assertEquals(2, vm.state.value.ruleCount)
        assertFalse(vm.state.value.detailsFailed)

        // A rule added on the Rules page counts when the page shows again.
        rules.rules += rule(4, 7)
        vm.refresh()
        assertEquals(3, vm.state.value.ruleCount)
    }

    @Test
    fun aFailedReadKeepsWhatWasShownAndSaysSoOnlyWhenThereIsNothing() {
        val rules = PageRules(listOf(rule(1, 7)))
        val details = PageDetails(null, failing = true)
        val vm = AccountPageViewModel(details, rules, 7)
        vm.refresh()
        assertTrue(vm.state.value.detailsFailed)
        assertNull(vm.state.value.details)

        details.failing = false
        details.details = IMAP_DETAILS
        vm.refresh()
        details.failing = true
        rules.failing = true
        vm.refresh()
        assertEquals(IMAP_DETAILS, vm.state.value.details)
        assertFalse(vm.state.value.detailsFailed)
        assertEquals(1, vm.state.value.ruleCount)
    }

    @Test
    fun theAccountPageCountsTheOutboxMessagesRemovingItWouldLose() =
        runTest {
            // #1462: read with the page, and again as the Remove dialog opens.
            val details = PageDetails(IMAP_DETAILS, unsent = 2)
            val vm = AccountPageViewModel(details, PageRules(emptyList()), 7)
            vm.refresh()
            assertEquals(2, vm.state.value.unsent)
            assertFalse(vm.state.value.unsentUnknown)

            details.unsent = 3
            vm.countUnsent()
            assertEquals(3, vm.state.value.unsent)
            assertEquals(listOf(7L, 7L), details.unsentAskedFor)

            // Unreadable: the dialog says they may be lost, rather than nothing.
            details.outboxFails = true
            vm.countUnsent()
            assertNull(vm.state.value.unsent)
            assertTrue(vm.state.value.unsentUnknown)
        }
}

internal val IMAP_DETAILS =
    AccountDetails(
        protocol = AccountProtocol.IMAP,
        signIn = SignInKind.PASSWORD,
        username = "ann@example.com",
        incoming = ServerConfig("imap.example.com", 993u, ConnectionSecurity.TLS),
        outgoing = ServerConfig("smtp.example.com", 587u, ConnectionSecurity.START_TLS),
        localOnly = false,
    )

private fun rule(
    id: Long,
    accountId: Long?,
) = RuleInfo(
    id,
    RuleInput(
        accountId = accountId,
        name = "Rule $id",
        enabled = true,
        matchAll = true,
        stopProcessing = false,
        conditions = listOf(RuleConditionInfo.Subject("x")),
        actions = listOf(RuleActionInfo.Flag),
    ),
)

private class PageDetails(
    var details: AccountDetails?,
    var failing: Boolean = false,
    var unsent: Int = 0,
    var outboxFails: Boolean = false,
) : AccountDetailsCore {
    val unsentAskedFor = mutableListOf<Long>()

    override suspend fun accountDetails(accountId: Long): AccountDetails? {
        if (failing) throw SyncFailure.Failed(SyncErrorKind.STORAGE)
        return details
    }

    override suspend fun unsentCount(accountId: Long): Int {
        unsentAskedFor += accountId
        if (outboxFails) throw OutboxFailure.Storage()
        return unsent
    }
}

private class PageRules(
    var rules: List<RuleInfo>,
) : RulesCore {
    var failing = false

    override suspend fun listRules(): List<RuleInfo> {
        if (failing) throw RulesFailure.Storage()
        return rules
    }

    override suspend fun saveRule(
        id: Long?,
        rule: RuleInput,
    ): Long = 0L

    override suspend fun deleteRule(id: Long) = Unit

    override suspend fun setRuleEnabled(
        id: Long,
        enabled: Boolean,
    ) = Unit

    override suspend fun moveRule(
        id: Long,
        index: Int,
    ) = Unit
}
