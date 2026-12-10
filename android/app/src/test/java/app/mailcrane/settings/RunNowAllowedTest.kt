package app.mailcrane.settings

import app.mailcrane.R
import app.mailcrane.core.RuleActionInfo
import app.mailcrane.core.RuleConditionInfo
import app.mailcrane.core.RuleInfo
import app.mailcrane.core.RuleInput
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** #1391: Run now runs only the rule the editor shows, so it waits while the draft differs from the saved one. */
class RunNowAllowedTest {
    private val saved =
        RuleInfo(
            4,
            RuleInput(
                accountId = 7,
                name = "Shop",
                enabled = true,
                matchAll = true,
                stopProcessing = false,
                conditions = listOf(RuleConditionInfo.From("example.org"), RuleConditionInfo.Subject("offer")),
                actions = listOf(RuleActionInfo.MarkRead, RuleActionInfo.Move(9)),
            ),
        )

    private val opened = RuleDraft.of(saved)

    private fun allowed(draft: RuleDraft) = runNowAllowed(draft, saved, accountId = 7)

    @Test
    fun anUnchangedRuleRuns() = assertTrue(allowed(opened))

    @Test
    fun anEditedConditionWaitsForASaveAndUndoingItRunsAgain() {
        val edited = opened.copy(conditions = opened.conditions.replaceFirst { it.copy(text = "example.net") })
        assertFalse(allowed(edited))
        assertTrue(allowed(edited.copy(conditions = opened.conditions)))
    }

    @Test
    fun spacesTheSaveTrimsAreTheSameRule() {
        assertTrue(allowed(opened.copy(name = "Shop ")))
        assertTrue(allowed(opened.copy(conditions = opened.conditions.replaceFirst { it.copy(text = " example.org") })))
    }

    @Test
    fun anIncompleteDraftDoesntRun() {
        assertFalse(allowed(opened.copy(conditions = opened.conditions.replaceFirst { it.copy(text = "") })))
        assertFalse(allowed(opened.copy(actions = opened.actions.map { it.copy(folderId = null) })))
    }

    @Test
    fun orderSwitchesAndScopeAreChangesToo() {
        assertFalse(allowed(opened.copy(conditions = opened.conditions.reversed())))
        assertFalse(allowed(opened.copy(actions = opened.actions.reversed())))
        assertFalse(allowed(opened.copy(enabled = false)))
        assertFalse(allowed(opened.copy(matchAll = false)))
        assertFalse(allowed(opened.copy(stopProcessing = true)))
        assertFalse(allowed(opened.copy(thisAccountOnly = false)))
    }

    @Test
    fun aNewOrMissingRuleDoesntRun() {
        assertFalse(runNowAllowed(opened, saved = null, accountId = 7))
        assertFalse(allowed(opened.copy(id = null)))
        assertFalse(allowed(opened.copy(id = 5)))
    }

    @Test
    fun aRuleForEveryAccountComparesTheSameWay() {
        val everyAccount = RuleInfo(4, saved.rule.copy(accountId = null))
        assertTrue(runNowAllowed(RuleDraft.of(everyAccount), everyAccount, accountId = 7))
        assertFalse(runNowAllowed(RuleDraft.of(everyAccount).copy(name = "Other"), everyAccount, accountId = 7))
    }

    @Test
    fun theHintSaysWhyRunNowIsOff() {
        assertNull(runNowBlockedReason(opened, saved, opened, accountId = 7))
        val edited = opened.copy(name = "Shops")
        assertEquals(R.string.rules_run_now_save_first, runNowBlockedReason(edited, saved, opened, accountId = 7))
        // Unknown how it was opened (a refused save shown again): still save first.
        assertEquals(R.string.rules_run_now_save_first, runNowBlockedReason(edited, saved, null, accountId = 7))
        // Self-review: the saved rule changed under an untouched editor; saving would overwrite the newer rule.
        val synced = RuleInfo(4, saved.rule.copy(enabled = false))
        assertEquals(R.string.rules_run_now_reopen, runNowBlockedReason(opened, synced, opened, accountId = 7))
        assertEquals(R.string.rules_run_now_deleted, runNowBlockedReason(opened, null, opened, accountId = 7))
    }

    @Test
    fun whileLoadingRunNowIsOffWithNoHint() {
        // #1391 review: after process death the list is empty until the first load; "deleted" would be wrong.
        assertEquals(RUN_NOW_WAIT, runNowBlockedReason(opened, null, opened, accountId = 7, loading = true))
        // A rule that is already there and unchanged can run.
        assertNull(runNowBlockedReason(opened, saved, opened, accountId = 7, loading = true))
    }

    @Test
    fun anUntouchedRuleSaveCouldntStoreStillRuns() {
        // #1391 self-review: a server rule with a blank name; the core runs it as saved.
        val blank = RuleInfo(4, saved.rule.copy(name = ""))
        assertTrue(runNowAllowed(RuleDraft.of(blank), blank, accountId = 7))
    }

    @Test
    fun aRuleSaveCantStoreSaysToFinishIt() {
        // #1391 review: a Move whose folder was cleared (it can't take messages) is not an edit to save.
        val cleared = opened.copy(actions = listOf(ActionDraft(ActionKind.MOVE, folderId = null)))
        assertEquals(R.string.rules_run_now_incomplete, runNowBlockedReason(cleared, saved, opened, accountId = 7))
        assertEquals(
            R.string.rules_run_now_incomplete,
            runNowBlockedReason(opened.copy(name = " "), saved, opened, accountId = 7),
        )
    }

    private fun <T> List<T>.replaceFirst(change: (T) -> T) = mapIndexed { i, v -> if (i == 0) change(v) else v }
}
