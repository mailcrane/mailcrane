package app.mailcrane.settings

import app.mailcrane.R
import app.mailcrane.core.CoreEvent
import app.mailcrane.core.FolderRole
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.MailboxCore
import app.mailcrane.core.MessageAction
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.RuleActionInfo
import app.mailcrane.core.RuleConditionInfo
import app.mailcrane.core.RuleField
import app.mailcrane.core.RuleInfo
import app.mailcrane.core.RuleInput
import app.mailcrane.core.RuleLocation
import app.mailcrane.core.RulePreview
import app.mailcrane.core.RulePreviewRow
import app.mailcrane.core.RuleRunsOn
import app.mailcrane.core.RuleValueSuggestion
import app.mailcrane.core.RulesCore
import app.mailcrane.core.RulesFailure
import app.mailcrane.core.ServerRulesNotice
import app.mailcrane.core.ServerSearchResult
import app.mailcrane.ui.components.first
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

private fun info(id: Long) =
    RuleInfo(
        id,
        RuleInput(
            accountId = null,
            name = "Rule $id",
            enabled = true,
            matchAll = true,
            stopProcessing = false,
            conditions = listOf(RuleConditionInfo.Subject("x")),
            actions = listOf(RuleActionInfo.Flag),
        ),
    )

internal data class SuggestCall(
    val accountId: Long?,
    val field: RuleField,
    val prefix: String,
    val limit: Int,
)

private fun subjectDraft(text: String) =
    RuleDraft(
        conditions = listOf(ConditionDraft(ConditionKind.SUBJECT, text)),
        actions = listOf(ActionDraft(ActionKind.MARK_READ)),
    )

/** Rule [id] as the editor opens it, unchanged. */
private fun opened(id: Long) = RuleDraft.of(info(id))

internal class FakeRules : RulesCore {
    var rules = listOf(info(1), info(2))
    var locations = emptyList<RuleLocation>()
    var notices = emptyList<ServerRulesNotice>()
    val switched = mutableListOf<Long>()

    /** Thrown by [listRules] (#1391 self-review: a failed first load). */
    var listFailure: RulesFailure? = null

    override suspend fun listRules(): List<RuleInfo> {
        listFailure?.let { throw it }
        return rules
    }

    /** Thrown by [saveRule], as the core refuses a move into a folder that can't take messages (#465). */
    var saveFailure: RulesFailure? = null

    val saved = mutableListOf<RuleInput>()

    /** The id [saveRule] answers; when set, the saved rule is listed under it (#2334). */
    var saveReturns: Long? = null

    /** [saveRule] waits for it when set (#2860 review). */
    var saveGate: CompletableDeferred<Unit>? = null

    /** The name the core stores for the one asked, as `rule_name` cleans it (#2860 review). */
    var storedName: (String) -> String = { it }

    override suspend fun saveRule(
        id: Long?,
        rule: RuleInput,
    ): Long {
        saveGate?.await()
        saveFailure?.let { throw it }
        saved += rule
        val made = saveReturns ?: return 0L
        rules = rules + RuleInfo(made, rule.copy(name = storedName(rule.name)))
        return made
    }

    /** What [suggestRuleValues] answers for a prefix, and the asks it got (#2333). */
    var suggest: (String) -> List<RuleValueSuggestion> = { emptyList() }
    val suggestAsks = mutableListOf<SuggestCall>()

    override suspend fun suggestRuleValues(
        accountId: Long?,
        field: RuleField,
        prefix: String,
        limit: Int,
    ): List<RuleValueSuggestion> {
        suggestAsks += SuggestCall(accountId, field, prefix, limit)
        return suggest(prefix)
    }

    /** What [previewRule] answers, or throws, and the asks it got (#2333). */
    var previewAnswer = RulePreview(3u, listOf(RulePreviewRow(1, "Ann", "Hello", 0)))
    var previewFailure: RulesFailure? = null
    val previewAsks = mutableListOf<Triple<RuleInput, Long, Int>>()

    override suspend fun previewRule(
        rule: RuleInput,
        folderId: Long,
        limit: Int,
    ): RulePreview {
        previewAsks += Triple(rule, folderId, limit)
        previewFailure?.let { throw it }
        return previewAnswer
    }

    override suspend fun deleteRule(id: Long) = Unit

    /** Thrown by [setRuleEnabled], as the core refuses a rule with no actions (#323). */
    var enableFailure: RulesFailure? = null

    override suspend fun setRuleEnabled(
        id: Long,
        enabled: Boolean,
    ) {
        enableFailure?.let { throw it }
    }

    override suspend fun moveRule(
        id: Long,
        index: Int,
    ) = Unit

    override suspend fun ruleLocations() = locations

    override suspend fun serverRulesNotices() = notices

    override suspend fun useServerRules(accountId: Long) {
        switched += accountId
        notices = notices.map { it.copy(switchRequested = true) }
    }
}

internal class FakeMailbox : MailboxCore {
    override val events = MutableSharedFlow<CoreEvent>()
    val synced = mutableListOf<Long>()

    /** What [countRuleMatches] answers, and the calls it and [runRuleOnExisting] got (#1369). */
    var matches = 50
    val counted = mutableListOf<Pair<Long, Long>>()
    val ran = mutableListOf<Pair<Long, Long>>()

    override suspend fun countRuleMatches(
        ruleId: Long,
        folderId: Long,
    ): Int {
        counted += ruleId to folderId
        return matches
    }

    override suspend fun runRuleOnExisting(
        ruleId: Long,
        folderId: Long,
        accountId: Long,
    ): Int {
        ran += ruleId to folderId
        return matches
    }

    override suspend fun listMessages(
        folderId: Long,
        offset: Int,
        limit: Int,
    ) = emptyList<MessageSummary>()

    override suspend fun syncFolder(folderId: Long) {
        synced += folderId
    }

    override suspend fun loadOlder(
        folderId: Long,
        count: Int,
    ) = 0

    override suspend fun refreshFolders(accountId: Long): Long? = null

    override suspend fun listFolders(accountId: Long) =
        listOf(
            FolderSummary(id = 10, displayName = "INBOX", role = FolderRole.INBOX, depth = 0u, unreadCount = 0u),
        )

    override suspend fun swipeAction(
        messageId: Long,
        action: MessageAction,
        undoable: Boolean,
    ) = Unit

    override suspend fun undoAction(messageId: Long) = false

    override suspend fun searchMessages(
        accountId: Long,
        folderId: Long?,
        query: String,
        limit: Int,
        offset: Int,
    ) = emptyList<MessageSummary>()

    override suspend fun searchServer(
        folderId: Long,
        query: String,
    ) = ServerSearchResult(false, 0u, emptyList())

    override suspend fun searchAllAccounts(
        query: String,
        limit: Int,
        offset: Int,
    ) = emptyList<MessageSummary>()
}

@OptIn(ExperimentalCoroutinesApi::class)
class RulesViewModelTest {
    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    @Test
    fun runOnTheInboxAsksWithTheCountBeforeAnythingRuns() =
        runTest {
            // #1369: "Run on the inbox now" counts first and runs only once the user confirms.
            val mailbox = FakeMailbox()
            val vm = RulesViewModel(FakeRules(), mailbox, 7)
            vm.previewRunOnInbox(opened(1))
            assertEquals(
                RunConfirm(ruleId = 1, folderId = 10, ruleName = "Rule 1", count = 50, counted = info(1).rule),
                vm.runConfirm.value,
            )
            assertEquals(listOf(1L to 10L), mailbox.counted)
            assertTrue("nothing runs before the confirm", mailbox.ran.isEmpty())
            // A second tap while the dialog shows neither counts again nor stacks a dialog.
            vm.previewRunOnInbox(opened(1))
            assertEquals(1, mailbox.counted.size)
            vm.confirmRun(opened(1))
            assertEquals(listOf(1L to 10L), mailbox.ran)
            assertNull(vm.runConfirm.value)
            assertEquals(R.plurals.rules_ran to 50, vm.results.first())
            // A confirm with nothing waiting (a double tap on Run) runs nothing more.
            vm.confirmRun(opened(1))
            assertEquals(1, mailbox.ran.size)
        }

    @Test
    fun anEditedRuleIsNeitherCountedNorRun() =
        runTest {
            // #1391: Run now with unsaved edits would count and run the saved rule, not the one on screen.
            val mailbox = FakeMailbox()
            val vm = RulesViewModel(FakeRules(), mailbox, 7)
            val edited = opened(1).copy(conditions = listOf(ConditionDraft(ConditionKind.SUBJECT, "y")))
            vm.previewRunOnInbox(edited)
            assertTrue(mailbox.counted.isEmpty())
            assertNull(vm.runConfirm.value)
            vm.confirmRun(opened(1))
            assertTrue(mailbox.ran.isEmpty())
        }

    @Test
    fun editsMadeWhileCountingAreNotRun() =
        runTest {
            // #1391 review: the editor stays editable while the count runs; the confirm checks the draft as it is
            // then, since the core would run the saved rule, not the one on screen.
            val mailbox = FakeMailbox()
            val vm = RulesViewModel(FakeRules(), mailbox, 7)
            vm.previewRunOnInbox(opened(1))
            assertNotNull(vm.runConfirm.value)
            val edited = opened(1).copy(conditions = listOf(ConditionDraft(ConditionKind.SUBJECT, "y")))
            vm.confirmRun(edited)
            assertTrue(mailbox.ran.isEmpty())
            assertNull(vm.runConfirm.value)
            assertEquals(R.string.rules_edited_nothing_ran to -1, vm.results.first())
        }

    @Test
    fun aConfirmAfterTheEditorClosedRunsTheSavedRule() =
        runTest {
            // Closing the editor drops its edits: what runs is what was counted.
            val mailbox = FakeMailbox()
            val vm = RulesViewModel(FakeRules(), mailbox, 7)
            vm.previewRunOnInbox(opened(1))
            vm.confirmRun(null)
            assertEquals(listOf(1L to 10L), mailbox.ran)
        }

    @Test
    fun aFailedFirstLoadIsNotALoadedEmptyList() =
        runTest {
            // #1391 self-review: an empty list after a failure says nothing about whether a rule was deleted.
            val core = FakeRules().apply { listFailure = RulesFailure.RuleGone() }
            val vm = RulesViewModel(core, FakeMailbox(), 7)
            assertFalse(vm.state.value.loading)
            assertFalse(vm.state.value.rulesLoaded)
            core.listFailure = null
            vm.refresh()
            assertTrue(vm.state.value.rulesLoaded)
        }

    @Test
    fun anotherRulesEditorDoesntBlockTheRun() =
        runTest {
            // #1391 self-review: Back during the count, then rule 2 or Add opened; the question is about rule 1.
            val mailbox = FakeMailbox()
            val vm = RulesViewModel(FakeRules(), mailbox, 7)
            vm.previewRunOnInbox(opened(1))
            vm.confirmRun(opened(2))
            assertEquals(listOf(1L to 10L), mailbox.ran)
            vm.previewRunOnInbox(opened(1))
            vm.confirmRun(RuleDraft())
            assertEquals(2, mailbox.ran.size)
        }

    @Test
    fun aRuleLeftIncompleteWhileCountingSaysToFinishIt() =
        runTest {
            val mailbox = FakeMailbox()
            val vm = RulesViewModel(FakeRules(), mailbox, 7)
            vm.previewRunOnInbox(opened(1))
            vm.confirmRun(opened(1).copy(name = ""))
            assertTrue(mailbox.ran.isEmpty())
            assertEquals(R.string.rules_run_now_incomplete to -1, vm.results.first())
        }

    @Test
    fun aRuleChangedUnderTheQuestionDoesntRun() =
        runTest {
            // #1391: a server-rules sync rewrites the rule between the count and the confirm.
            val core = FakeRules()
            val mailbox = FakeMailbox()
            val vm = RulesViewModel(core, mailbox, 7)
            vm.previewRunOnInbox(opened(1))
            assertNotNull(vm.runConfirm.value)
            core.rules = listOf(RuleInfo(1, info(1).rule.copy(conditions = listOf(RuleConditionInfo.Subject("z")))))
            vm.confirmRun(opened(1))
            assertTrue(mailbox.ran.isEmpty())
            assertNull(vm.runConfirm.value)
            assertEquals(R.string.rules_changed_count_again to -1, vm.results.first())
        }

    @Test
    fun aRuleDeletedUnderTheQuestionSaysSo() =
        runTest {
            val core = FakeRules()
            val mailbox = FakeMailbox()
            val vm = RulesViewModel(core, mailbox, 7)
            vm.previewRunOnInbox(opened(1))
            core.rules = listOf(info(2))
            vm.confirmRun(opened(1))
            assertTrue(mailbox.ran.isEmpty())
            assertEquals(R.string.rules_run_gone to -1, vm.results.first())
        }

    @Test
    fun aRuleTheScreenHasntSeenChangeIsntCounted() =
        runTest {
            // #1391 self-review: a sync changed the rule before the screen's list caught up; the count would be
            // for a rule the user never saw.
            val core = FakeRules()
            val mailbox = FakeMailbox()
            val vm = RulesViewModel(core, mailbox, 7)
            core.rules = listOf(RuleInfo(1, info(1).rule.copy(conditions = listOf(RuleConditionInfo.Subject("z")))))
            vm.previewRunOnInbox(opened(1))
            assertTrue(mailbox.counted.isEmpty())
            assertNull(vm.runConfirm.value)
            assertEquals(R.string.rules_changed_count_again to -1, vm.results.first())
        }

    @Test
    fun cancellingTheRunChangesNothing() =
        runTest {
            val mailbox = FakeMailbox()
            val vm = RulesViewModel(FakeRules(), mailbox, 7)
            vm.previewRunOnInbox(opened(2))
            assertNotNull(vm.runConfirm.value)
            vm.cancelRun()
            assertNull(vm.runConfirm.value)
            vm.confirmRun(opened(2))
            assertTrue(mailbox.ran.isEmpty())
        }

    /** #1369 review: leaving Rules with the question open doesn't ask it again on a later visit. */
    @Test
    fun leavingTheScreenDropsTheQuestion() =
        runTest {
            val mailbox = FakeMailbox()
            val vm = RulesViewModel(FakeRules(), mailbox, 7)
            vm.screenAttached(true)
            vm.previewRunOnInbox(opened(2))
            assertNotNull(vm.runConfirm.value)
            vm.screenAttached(false)
            vm.screenAttached(true)
            assertNull(vm.runConfirm.value)
            vm.confirmRun(opened(2))
            assertTrue(mailbox.ran.isEmpty())
        }

    @Test
    fun aRuleMatchingNothingSaysSoWithoutAsking() =
        runTest {
            val mailbox = FakeMailbox().apply { matches = 0 }
            val vm = RulesViewModel(FakeRules(), mailbox, 7)
            vm.previewRunOnInbox(opened(1))
            assertNull(vm.runConfirm.value)
            assertEquals(R.string.rules_run_none to -1, vm.results.first())
            assertTrue(mailbox.ran.isEmpty())
        }

    @Test
    fun aRemovedFolderShowsUpInTheOpenRulesScreen() =
        runTest {
            // Manage folders deletes a folder while the Rules screen stays open (#323).
            val core = FakeRules()
            val mailbox = FakeMailbox()
            val vm = RulesViewModel(core, mailbox, 7)
            assertEquals(
                null,
                vm.state.value.rules
                    .first()
                    .missingFolder,
            )
            core.rules = listOf(info(1).copy(missingFolder = "Receipts"), info(2))
            mailbox.events.emit(CoreEvent.FolderChanged(5))
            assertEquals(
                "Receipts",
                vm.state.value.rules
                    .first()
                    .missingFolder,
            )
            // And when the screen is shown again.
            core.rules = listOf(info(1), info(2).copy(missingFolder = "Old"))
            vm.refresh()
            assertEquals(
                "Old",
                vm.state.value.rules[1]
                    .missingFolder,
            )
        }

    @Test
    fun turningOnARuleWithNothingToDoIsExplained() =
        runTest {
            val core = FakeRules().apply { enableFailure = RulesFailure.Invalid() }
            val vm = RulesViewModel(core, FakeMailbox(), 7)
            vm.setEnabled(1, true)
            assertEquals(R.string.rules_enable_no_actions, vm.results.first().first)
        }

    @Test
    fun aRefusedSaveSaysWhyAndReopensTheEditor() =
        runTest {
            // #465 review: a move target the editor couldn't see as virtual (another account's Starred) is
            // refused by the core. The user's edits come back, with a message that says what to fix.
            val core = FakeRules().apply { saveFailure = RulesFailure.TargetCantTakeMessages() }
            val vm = RulesViewModel(core, FakeMailbox(), 7)
            vm.screenAttached(true)
            val draft =
                RuleDraft(
                    name = "Old",
                    conditions = listOf(ConditionDraft(ConditionKind.SUBJECT, "sale")),
                    actions = listOf(ActionDraft(ActionKind.MOVE, 99)),
                )
            assertEquals(true, vm.save(draft))
            assertEquals(R.string.rules_target_refused, vm.results.first().first)
            // Held in the view model (#502), so it outlives a configuration change; the screen clears it.
            assertEquals(draft, vm.refusedDraft.value)
            vm.refusedDraftShown(draft)
            assertNull(vm.refusedDraft.value)
        }

    @Test
    fun aRuleDeletedMeanwhileSaysSoAndDoesntReopen() =
        runTest {
            // #502: a rule that no longer exists says so, never "can't take messages", and has nothing to reopen.
            val core = FakeRules().apply { saveFailure = RulesFailure.RuleGone() }
            val vm = RulesViewModel(core, FakeMailbox(), 7)
            val draft =
                RuleDraft(
                    id = 5,
                    name = "Old",
                    conditions = listOf(ConditionDraft(ConditionKind.SUBJECT, "sale")),
                    actions = listOf(ActionDraft(ActionKind.MARK_READ)),
                )
            assertEquals(true, vm.save(draft))
            assertEquals(R.string.rules_gone, vm.results.first().first)
            assertNull(vm.refusedDraft.value)
        }

    @Test
    fun aNewRuleTheCoreFindsIncompleteKeepsItsEdits() =
        runTest {
            // #502 self-review: the core's own check is a generic failure, and the edits come back; a new rule can't
            // have been deleted. (A name the core strips to nothing, such as U+0085, is caught here first now: #2350.)
            val core = FakeRules().apply { saveFailure = RulesFailure.Invalid() }
            val vm = RulesViewModel(core, FakeMailbox(), 7)
            vm.screenAttached(true)
            val draft =
                RuleDraft(
                    name = "Sale",
                    conditions = listOf(ConditionDraft(ConditionKind.SUBJECT, "sale")),
                    actions = listOf(ActionDraft(ActionKind.MARK_READ)),
                )
            assertEquals(true, vm.save(draft))
            assertEquals(R.string.rules_incomplete, vm.results.first().first)
            assertEquals(draft, vm.refusedDraft.value)
        }

    @Test
    fun aRefusalLandingAfterTheScreenWentIsntHeld() =
        runTest {
            // #1110 review: Save then Back at once; the late refusal is said, never shown on a later visit.
            val core = FakeRules().apply { saveFailure = RulesFailure.TargetCantTakeMessages() }
            val vm = RulesViewModel(core, FakeMailbox(), 7)
            vm.screenAttached(false)
            val draft =
                RuleDraft(
                    name = "A",
                    conditions = listOf(ConditionDraft(ConditionKind.SUBJECT, "x")),
                    actions = listOf(ActionDraft(ActionKind.MARK_READ)),
                )
            assertEquals(true, vm.save(draft))
            assertEquals(R.string.rules_target_refused, vm.results.first().first)
            assertNull(vm.refusedDraft.value)
        }

    @Test
    fun showingADraftKeepsANewerOne() {
        // #1110 review: compare-and-clear, so a refusal that landed meanwhile isn't lost.
        val vm =
            RulesViewModel(FakeRules().apply { saveFailure = RulesFailure.TargetCantTakeMessages() }, FakeMailbox(), 7)
        vm.screenAttached(true)
        val a =
            RuleDraft(
                id = 1,
                name = "A",
                conditions = listOf(ConditionDraft(ConditionKind.SUBJECT, "x")),
                actions = listOf(ActionDraft(ActionKind.MARK_READ)),
            )
        val c = a.copy(id = 3, name = "C")
        vm.save(c)
        assertEquals(c, vm.refusedDraft.value)
        vm.refusedDraftShown(a)
        assertEquals(c, vm.refusedDraft.value)
        vm.refusedDraftShown(c)
        assertNull(vm.refusedDraft.value)
    }

    @Test
    fun openingOrSavingTheSameRuleDropsItsOlderRefusal() {
        // #1110 review: a stale refused draft never reopens over a newer edit of the same rule.
        val core = FakeRules().apply { saveFailure = RulesFailure.TargetCantTakeMessages() }
        val vm = RulesViewModel(core, FakeMailbox(), 7)
        vm.screenAttached(true)
        val a =
            RuleDraft(
                id = 1,
                name = "A",
                conditions = listOf(ConditionDraft(ConditionKind.SUBJECT, "x")),
                actions = listOf(ActionDraft(ActionKind.MARK_READ)),
            )
        vm.save(a)
        assertEquals(a, vm.refusedDraft.value)
        vm.supersede(2)
        assertEquals(a, vm.refusedDraft.value)
        vm.supersede(1)
        assertNull(vm.refusedDraft.value)
    }

    @Test
    fun aRefusedDraftWaitsWhileAnotherRuleIsOpen() {
        // #502: the screen's guard. A refusal never replaces a rule opened since (or Add); it opens once the
        // editor is closed, with a virtual target cleared against the folders known then.
        val refused = RuleDraft(id = 1, name = "A", actions = listOf(ActionDraft(ActionKind.MOVE, 99)))
        val other = RuleDraft(name = "B")
        assertNull(refusedToReopen(other, refused, emptyList()))
        assertEquals(refused, refusedToReopen(null, refused, emptyList()))
        assertNull(refusedToReopen(null, null, emptyList()))
        val starred =
            FolderSummary(99, "Starred", FolderRole.STARRED, 0u, 0u, canTakeMoves = false, canHoldSubfolders = false)
        val cleared = refusedToReopen(null, refused, listOf(starred))
        assertNotNull(cleared)
        assertNull(cleared!!.actions.single().folderId)
    }

    @Test
    fun withoutServerRulesNothingIsMarked() {
        val vm = RulesViewModel(FakeRules(), FakeMailbox(), 7)
        val state = vm.state.value
        assertEquals(2, state.rules.size)
        assertFalse(state.showsLocations)
        assertNull(state.notice)
    }

    @Test
    fun locationsAreShownPerRule() {
        val rules =
            FakeRules().apply {
                locations =
                    listOf(RuleLocation(1, RuleRunsOn.SERVER), RuleLocation(2, RuleRunsOn.DEVICE))
            }
        val state = RulesViewModel(rules, FakeMailbox(), 7).state.value
        assertTrue(state.showsLocations)
        assertEquals(RuleRunsOn.SERVER, state.locations[1])
        assertEquals(RuleRunsOn.DEVICE, state.locations[2])
    }

    @Test
    fun onlyThisAccountsNoticeShowsAndSwitchingIsExplicit() {
        val rules =
            FakeRules().apply {
                notices =
                    listOf(
                        ServerRulesNotice(3, "c@example.org", "Other", false),
                        ServerRulesNotice(7, "a@example.org", "Vacation", false),
                    )
            }
        val mailbox = FakeMailbox()
        val vm = RulesViewModel(rules, mailbox, 7)
        assertEquals(
            "Vacation",
            vm.state.value.notice
                ?.scriptName,
        )
        // Nothing switches by itself.
        assertTrue(rules.switched.isEmpty())
        vm.useServerRules()
        assertEquals(listOf(7L), rules.switched)
        assertEquals(listOf(10L), mailbox.synced)
        assertEquals(
            true,
            vm.state.value.notice
                ?.switchRequested,
        )
    }

    @Test
    fun thePreviewCountsOnceTypingStops() =
        runTest {
            // #2333: five edits inside the 400 ms debounce make one count, of the last draft, in the inbox.
            val core = FakeRules()
            val vm = RulesViewModel(core, FakeMailbox(), 7)
            vm.screenAttached(true)
            listOf("s", "sa", "sal", "sale", "sales").forEach {
                vm.editorChanged(subjectDraft(it))
                advanceTimeBy(100)
            }
            assertEquals(RulePreviewState.Checking, vm.preview.value)
            assertTrue(core.previewAsks.isEmpty())
            advanceTimeBy(PREVIEW_DEBOUNCE_MS + 1)
            runCurrent()
            assertEquals(1, core.previewAsks.size)
            val (rule, folder, limit) = core.previewAsks.single()
            assertEquals(listOf(RuleConditionInfo.Subject("sales")), rule.conditions)
            assertEquals(10L, folder)
            assertEquals(PREVIEW_ROWS, limit)
            assertEquals(RulePreviewState.Ready(3, core.previewAnswer.sample, all = false), vm.preview.value)
        }

    @Test
    fun anActionOnlyEditDoesntCountAgain() =
        runTest {
            val core = FakeRules()
            val vm = RulesViewModel(core, FakeMailbox(), 7)
            vm.screenAttached(true)
            vm.editorChanged(subjectDraft("sale"))
            advanceTimeBy(PREVIEW_DEBOUNCE_MS + 1)
            runCurrent()
            vm.editorChanged(subjectDraft("sale").copy(name = "Sales", actions = listOf(ActionDraft(ActionKind.FLAG))))
            advanceTimeBy(PREVIEW_DEBOUNCE_MS * 3)
            runCurrent()
            assertEquals(1, core.previewAsks.size)
            assertTrue(vm.preview.value is RulePreviewState.Ready)
        }

    @Test
    fun showAllCountsAtOnceWithMoreRows() =
        runTest {
            val core = FakeRules()
            val vm = RulesViewModel(core, FakeMailbox(), 7)
            vm.screenAttached(true)
            vm.editorChanged(subjectDraft("sale"))
            advanceTimeBy(PREVIEW_DEBOUNCE_MS + 1)
            runCurrent()
            vm.showAllMatches()
            runCurrent()
            assertEquals(listOf(PREVIEW_ROWS, PREVIEW_ROWS_ALL), core.previewAsks.map { it.third })
            assertEquals(true, (vm.preview.value as RulePreviewState.Ready).all)
        }

    @Test
    fun anIncompleteOrFailedPreviewSaysSo() =
        runTest {
            val core = FakeRules()
            val vm = RulesViewModel(core, FakeMailbox(), 7)
            vm.screenAttached(true)
            vm.editorChanged(subjectDraft(" "))
            advanceTimeBy(PREVIEW_DEBOUNCE_MS + 1)
            assertEquals(RulePreviewState.Incomplete, vm.preview.value)
            assertTrue(core.previewAsks.isEmpty())
            core.previewFailure = RulesFailure.Storage()
            vm.editorChanged(subjectDraft("sale"))
            advanceTimeBy(PREVIEW_DEBOUNCE_MS + 1)
            runCurrent()
            assertEquals(RulePreviewState.Unavailable, vm.preview.value)
            core.previewFailure = RulesFailure.Invalid()
            vm.editorChanged(subjectDraft("sales"))
            advanceTimeBy(PREVIEW_DEBOUNCE_MS + 1)
            runCurrent()
            assertEquals(RulePreviewState.Incomplete, vm.preview.value)
            // A closed editor has no line, and nothing counts later.
            vm.editorChanged(null)
            assertEquals(RulePreviewState.Hidden, vm.preview.value)
        }

    @Test
    fun suggestionsFollowTheLastAsk() =
        runTest {
            // #2333: focus asks at once; typing waits 250 ms and only the newest ask's values show.
            val core = FakeRules().apply { suggest = { p -> listOf(RuleValueSuggestion("$p@x.org", p, "", 2u)) } }
            val vm = RulesViewModel(core, FakeMailbox(), 7)
            vm.screenAttached(true)
            vm.editorChanged(RuleDraft(conditions = listOf(ConditionDraft(ConditionKind.FROM, ""))))
            vm.askSuggestions(0, ConditionKind.FROM, "")
            runCurrent()
            assertEquals(listOf(SuggestCall(7, RuleField.FROM, "", SUGGESTION_LIMIT)), core.suggestAsks)
            vm.askSuggestions(0, ConditionKind.FROM, "a")
            advanceTimeBy(100)
            vm.askSuggestions(0, ConditionKind.FROM, "al ")
            advanceTimeBy(SUGGEST_DEBOUNCE_MS + 1)
            runCurrent()
            assertEquals(listOf("", "al"), core.suggestAsks.map { it.prefix })
            val shown = vm.suggestions.value
            assertNotNull(shown)
            assertEquals(0, shown!!.index)
            assertEquals("al ", shown.prefix)
            assertEquals(listOf("al@x.org"), shown.values.map { it.value })
            // Older than takes no suggestions.
            vm.askSuggestions(1, ConditionKind.OLDER_THAN, "3")
            runCurrent()
            assertNull(vm.suggestions.value)
        }

    @Test
    fun aRuleForEveryAccountSuggestsFromEveryAccount() =
        runTest {
            val core = FakeRules()
            val vm = RulesViewModel(core, FakeMailbox(), 7)
            vm.editorChanged(RuleDraft(thisAccountOnly = false))
            vm.askSuggestions(0, ConditionKind.TO_CC, "")
            runCurrent()
            assertEquals(listOf(SuggestCall(null, RuleField.TO_OR_CC, "", SUGGESTION_LIMIT)), core.suggestAsks)
        }

    @Test
    fun aBlankNameSavesUnderTheMadeUpName() =
        runTest {
            val core = FakeRules()
            val vm = RulesViewModel(core, FakeMailbox(), 7)
            vm.screenAttached(true)
            assertEquals(true, vm.save(subjectDraft("sale"), "Subject “sale” → Mark read"))
            assertEquals(true, vm.save(subjectDraft("sale").copy(name = "Mine"), "Subject “sale” → Mark read"))
            assertEquals(listOf("Subject “sale” → Mark read", "Mine"), core.saved.map { it.name })
            // With neither, it stays in the editor.
            assertEquals(false, vm.save(subjectDraft("sale")))
        }

    @Test
    fun aNameOfOnlyInvisibleCharactersSavesUnderTheMadeUpName() =
        runTest {
            // Review on #2350: the core strips U+200B and the like from a name and refuses what's left empty, so such
            // a name is blank here too.
            val core = FakeRules()
            val vm = RulesViewModel(core, FakeMailbox(), 7)
            vm.screenAttached(true)
            val invisible = subjectDraft("sale").copy(name = " \u200B\u2060\uFEFF ")
            assertEquals(true, vm.save(invisible, "Subject “sale” → Mark read"))
            assertEquals(listOf("Subject “sale” → Mark read"), core.saved.map { it.name })
            assertEquals(false, vm.save(invisible))
        }

    @Test
    fun removingAConditionDropsItsSuggestions() =
        runTest {
            // #2333 self-review: suggestions go with their condition's place, so a removal must not leave them
            // under the condition that moved up.
            val core = FakeRules().apply { suggest = { p -> listOf(RuleValueSuggestion("$p@x.org", p, "", 1u)) } }
            val vm = RulesViewModel(core, FakeMailbox(), 7)
            val two = RuleDraft(conditions = listOf(ConditionDraft(ConditionKind.FROM, "ali"), ConditionDraft()))
            vm.editorChanged(two)
            vm.askSuggestions(0, ConditionKind.FROM, "ali")
            advanceTimeBy(SUGGEST_DEBOUNCE_MS + 1)
            runCurrent()
            assertNotNull(vm.suggestions.value)
            vm.editorChanged(two.copy(conditions = two.conditions.drop(1)))
            assertNull(vm.suggestions.value)
            // A change of kind at the asking condition drops them too; typing doesn't.
            vm.editorChanged(two)
            vm.askSuggestions(0, ConditionKind.FROM, "ali")
            advanceTimeBy(SUGGEST_DEBOUNCE_MS + 1)
            runCurrent()
            vm.editorChanged(
                two.copy(conditions = listOf(ConditionDraft(ConditionKind.FROM, "alic"), ConditionDraft())),
            )
            assertNotNull(vm.suggestions.value)
            vm.editorChanged(
                two.copy(conditions = listOf(ConditionDraft(ConditionKind.SUBJECT, "alic"), ConditionDraft())),
            )
            assertNull(vm.suggestions.value)
        }

    private fun quickDraft() =
        RuleDraft(
            conditions = listOf(ConditionDraft(ConditionKind.FROM, "ann@example.org")),
            actions = listOf(ActionDraft(ActionKind.ARCHIVE)),
        )

    private fun quickInput() =
        RuleInput(
            accountId = 7,
            name = "Made up",
            enabled = true,
            matchAll = true,
            stopProcessing = false,
            conditions = listOf(RuleConditionInfo.From("ann@example.org")),
            actions = listOf(RuleActionInfo.Archive),
        )

    @Test
    fun aQuickSaveWithoutApplyNowSavesOneRuleAndMovesNothing() =
        runTest {
            val core = FakeRules().apply { saveReturns = 5 }
            val mailbox = FakeMailbox()
            val vm = RulesViewModel(core, mailbox, 7)
            vm.saveQuick(quickDraft(), applyNow = false, inboxId = 10, madeUpName = "Made up")
            assertEquals(listOf(quickInput()), core.saved)
            assertTrue(mailbox.counted.isEmpty())
            assertTrue(mailbox.ran.isEmpty())
            assertEquals(QuickSave.Done(R.string.rules_quick_saved to -1), vm.quick.value)
        }

    @Test
    fun aQuickSaveWithApplyNowSavesCountsThenRunsTheSavedRule() =
        runTest {
            val core = FakeRules().apply { saveReturns = 5 }
            val mailbox = FakeMailbox()
            val vm = RulesViewModel(core, mailbox, 7)
            vm.saveQuick(quickDraft(), applyNow = true, inboxId = 10, madeUpName = "Made up")
            assertEquals(listOf(quickInput()), core.saved)
            assertEquals(listOf(5L to 10L), mailbox.counted)
            assertEquals(listOf(5L to 10L), mailbox.ran)
            assertEquals(QuickSave.Done(R.plurals.rules_ran to 50), vm.quick.value)
        }

    @Test
    fun aQuickSaveThatMatchesNothingRunsNothing() =
        runTest {
            val core = FakeRules().apply { saveReturns = 5 }
            val mailbox = FakeMailbox().apply { matches = 0 }
            val vm = RulesViewModel(core, mailbox, 7)
            vm.saveQuick(quickDraft(), applyNow = true, inboxId = 10, madeUpName = "Made up")
            assertTrue(mailbox.ran.isEmpty())
            assertEquals(QuickSave.Done(R.string.rules_quick_saved_none to -1), vm.quick.value)
        }

    @Test
    fun aSecondQuickSaveWhileTheFirstIsDoneMakesNoSecondRule() =
        runTest {
            val core = FakeRules().apply { saveReturns = 5 }
            val vm = RulesViewModel(core, FakeMailbox(), 7)
            vm.saveQuick(quickDraft(), applyNow = false, inboxId = 10, madeUpName = "Made up")
            vm.saveQuick(quickDraft(), applyNow = false, inboxId = 10, madeUpName = "Made up")
            assertEquals(1, core.saved.size)
            vm.quickClosed()
            assertEquals(QuickSave.Idle, vm.quick.value)
        }

    @Test
    fun aQuickSaveWhoseNameTheCoreCleansStillRuns() =
        runTest {
            // #2860 review: a made-up name with a hidden character came back cleaned, and nothing ran.
            val core =
                FakeRules().apply {
                    saveReturns = 5
                    storedName = { it.replace("\u200B", "") }
                }
            val mailbox = FakeMailbox()
            val vm = RulesViewModel(core, mailbox, 7)
            vm.saveQuick(quickDraft(), applyNow = true, inboxId = 10, madeUpName = "Made\u200B up")
            assertEquals(listOf(5L to 10L), mailbox.ran)
            assertEquals(QuickSave.Done(R.plurals.rules_ran to 50), vm.quick.value)
        }

    @Test
    fun aSaveLeftRunningByAClosedSheetMakesNoSecondRule() =
        runTest {
            // #2860 review: the next sheet's Save got past Idle, and the first save closed it with its note.
            val core =
                FakeRules().apply {
                    saveReturns = 5
                    saveGate = CompletableDeferred()
                }
            val vm = RulesViewModel(core, FakeMailbox(), 7)
            vm.saveQuick(quickDraft(), applyNow = false, inboxId = 10, madeUpName = "Made up")
            vm.quickClosed()
            // The next sheet shows the save still running, not a Save that does nothing (#2860 self-review).
            assertEquals(QuickSave.Saving, vm.quick.value)
            vm.saveQuick(quickDraft(), applyNow = false, inboxId = 10, madeUpName = "Made up")
            core.saveGate!!.complete(Unit)
            runCurrent()
            assertEquals(1, core.saved.size)
            assertEquals(QuickSave.Idle, vm.quick.value)
            // Once it has ended, the open sheet saves as usual.
            vm.saveQuick(quickDraft(), applyNow = false, inboxId = 10, madeUpName = "Made up")
            runCurrent()
            assertEquals(2, core.saved.size)
            assertEquals(QuickSave.Done(R.string.rules_quick_saved to -1), vm.quick.value)
        }

    @Test
    fun aRefusedQuickSaveSaysSoAndCanBeTriedAgain() =
        runTest {
            val core = FakeRules().apply { saveFailure = RulesFailure.TargetCantTakeMessages() }
            val vm = RulesViewModel(core, FakeMailbox(), 7)
            vm.saveQuick(quickDraft(), applyNow = false, inboxId = 10, madeUpName = "Made up")
            assertEquals(QuickSave.Idle, vm.quick.value)
            assertEquals(R.string.rules_target_refused to -1, vm.results.first())
        }
}
