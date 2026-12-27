package app.mailcrane.settings

import android.app.Application
import androidx.compose.foundation.layout.Box
import androidx.compose.runtime.Composable
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.text.TextLayoutResult
import app.mailcrane.R
import app.mailcrane.core.RuleActionInfo
import app.mailcrane.core.RuleConditionInfo
import app.mailcrane.core.RulePrefill
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** The quick create-rule sheet (#2334), over a fake core. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class CreateRuleSheetTest {
    @get:Rule
    val compose = createComposeRule()

    private val full =
        RulePrefill(
            accountId = 2,
            folderId = 20,
            fromAddress = "news@shop.example",
            fromName = "Shop",
            fromDomain = "@shop.example",
            listId = "<deals.shop.example>",
            subject = "Weekly deals",
        )

    private class Shown(
        val core: FakeRules = FakeRules().apply { saveReturns = 5 },
        val mailbox: FakeMailbox = FakeMailbox(),
    ) {
        var closed = false
        var note: Pair<Int, Int>? = null
        var more: Pair<Long, RuleDraft>? = null
    }

    private fun show(
        prefill: RulePrefill,
        shown: Shown = Shown(),
    ): Shown {
        val viewModel = RulesViewModel(shown.core, shown.mailbox, prefill.accountId)
        compose.setContent {
            MailcraneTheme {
                QuickRuleSheet(
                    prefill = prefill,
                    stateKey = "quick-rule-test",
                    onClose = {
                        shown.closed = true
                        shown.note = it
                    },
                    onMore = { account, draft -> shown.more = account to draft },
                    viewModel = viewModel,
                )
            }
        }
        compose.waitForIdle()
        return shown
    }

    private fun absent(match: QuickMatch) =
        compose.onAllNodesWithTag("$QUICK_MATCH_TAG-${match.name}").fetchSemanticsNodes().isEmpty()

    private fun matchNode(match: QuickMatch) = compose.onNodeWithTag("$QUICK_MATCH_TAG-${match.name}")

    private fun layoutOf(node: SemanticsNodeInteraction): TextLayoutResult {
        val layouts = mutableListOf<TextLayoutResult>()
        val action = node.fetchSemanticsNode().config[SemanticsActions.GetTextLayoutResult].action
        action!!.invoke(layouts)
        return layouts.single()
    }

    @Test
    fun aChoiceSurvivesARotationThatMovesTheSheetToTheOtherPane() {
        // #2860 QA: one pane and two put the sheet in different places, so landscape started it over on the list.
        val viewModel = RulesViewModel(FakeRules(), FakeMailbox(), full.accountId)
        var twoPanes = false
        val restore = StateRestorationTester(compose)
        restore.setContent {
            MailcraneTheme {
                val sheet: @Composable () -> Unit = {
                    QuickRuleSheet(full, "quick-rule-test", onClose = {}, onMore = { _, _ -> }, viewModel = viewModel)
                }
                if (twoPanes) Box { sheet() } else sheet()
            }
        }
        matchNode(QuickMatch.SUBJECT).performScrollTo().performClick()
        twoPanes = true
        restore.emulateSavedInstanceStateRestore()
        matchNode(QuickMatch.SUBJECT).assertIsSelected()
    }

    @Test
    @Config(qualifiers = "w411dp-h891dp", fontScale = 2.0f)
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun largeTextKeepsSaveOnOneLineAndAnAddressWhole() {
        // #2860 QA: at font scale 2.0 Save wrapped one letter per line and a long address ended in an ellipsis.
        // The scale is the configuration's, so it reaches the sheet's own window; native graphics, so text wraps.
        val long = full.copy(fromAddress = "weekly-deals-and-offers@newsletters.shop.example")
        val viewModel = RulesViewModel(FakeRules(), FakeMailbox(), long.accountId)
        compose.setContent {
            MailcraneTheme {
                QuickRuleSheet(long, "quick-rule-test", onClose = {}, onMore = { _, _ -> }, viewModel = viewModel)
            }
        }
        compose.waitForIdle()
        val save = RuntimeEnvironment.getApplication().getString(R.string.rules_save)
        assertEquals(1, layoutOf(compose.onNodeWithText(save, useUnmergedTree = true)).lineCount)
        val sender = compose.onNodeWithText("weekly-deals-and-offers", substring = true, useUnmergedTree = true)
        assertFalse(layoutOf(sender).hasVisualOverflow)
    }

    @Test
    fun aMessageWithAListIdStartsOnTheListAndOffersEveryMatch() {
        show(full)
        QuickMatch.entries.forEach { matchNode(it).assertIsDisplayed() }
        matchNode(QuickMatch.LIST).assertIsSelected()
    }

    @Test
    fun aMessageWithoutAListIdOrDomainStartsOnTheSenderAndHidesTheRest() {
        show(full.copy(listId = null, fromDomain = null))
        matchNode(QuickMatch.SENDER).assertIsSelected()
        matchNode(QuickMatch.SUBJECT).assertIsDisplayed()
        assertTrue(absent(QuickMatch.LIST))
        assertTrue(absent(QuickMatch.DOMAIN))
    }

    @Test
    fun aSubjectOnlyMessageHasOneChoice() {
        show(full.copy(listId = null, fromDomain = null, fromAddress = null, subject = "Re: Hello"))
        matchNode(QuickMatch.SUBJECT).assertIsSelected()
        assertTrue(absent(QuickMatch.SENDER))
    }

    @Test
    fun savingMakesOneRuleUnderTheMessagesAccountAndMovesNothing() {
        val shown = show(full)
        matchNode(QuickMatch.SENDER).performScrollTo().performClick()
        compose.onNodeWithTag("$QUICK_DO_TAG-ARCHIVE").performScrollTo().performClick()
        compose.onNodeWithTag(QUICK_APPLY_TAG).assertIsOff()
        compose.onNodeWithTag(QUICK_SAVE_TAG).performScrollTo().performClick()
        // A second tap while the first is saving, or after, makes no second rule.
        compose.waitForIdle()
        assertEquals(1, shown.core.saved.size)
        val saved = shown.core.saved.single()
        assertEquals(2L, saved.accountId)
        assertEquals(listOf(RuleConditionInfo.From("news@shop.example")), saved.conditions)
        assertEquals(listOf(RuleActionInfo.Archive), saved.actions)
        assertTrue(shown.mailbox.ran.isEmpty())
        assertEquals(R.string.rules_quick_saved to -1, shown.note)
    }

    @Test
    fun applyNowRunsTheSavedRuleOnTheInbox() {
        val shown = show(full)
        compose.onNodeWithTag("$QUICK_DO_TAG-MARK_READ").performScrollTo().performClick()
        compose.onNodeWithTag(QUICK_APPLY_TAG).performScrollTo().performClick()
        compose.onNodeWithTag(QUICK_SAVE_TAG).performScrollTo().performClick()
        compose.waitForIdle()
        assertEquals(listOf(5L to 10L), shown.mailbox.ran)
        assertEquals(R.plurals.rules_ran to 50, shown.note)
    }

    @Test
    fun deleteWithApplyNowAsksFirst() {
        val shown = show(full)
        compose.onNodeWithTag("$QUICK_DO_TAG-DELETE").performScrollTo().performClick()
        compose.onNodeWithTag(QUICK_APPLY_TAG).performScrollTo().performClick()
        compose.onNodeWithTag(QUICK_SAVE_TAG).performScrollTo().performClick()
        compose.waitForIdle()
        assertTrue(shown.core.saved.isEmpty())
        compose.onNodeWithTag(QUICK_DELETE_CONFIRM_TAG).performClick()
        compose.waitForIdle()
        assertEquals(1, shown.core.saved.size)
        assertEquals(1, shown.mailbox.ran.size)
    }

    @Test
    fun moreOptionsHandsOverTheSameRule() {
        val shown = show(full)
        compose.onNodeWithText("More options").performScrollTo().performClick()
        val (account, draft) = shown.more!!
        assertEquals(2L, account)
        assertEquals(listOf(ConditionDraft(ConditionKind.LIST_ID, "<deals.shop.example>")), draft.conditions)
        assertNull(shown.note)
        assertTrue(shown.core.saved.isEmpty())
    }
}
