package app.mailcrane.settings

import android.app.Application
import androidx.compose.material3.SnackbarHostState
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsToggleable
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import app.mailcrane.R
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class RuleEditorTest {
    @get:Rule
    val compose = createComposeRule()

    @Test
    fun aRefusalIsShownInTheEditor() {
        // #482 review: a save the core refuses opens the editor again; its message must show there, not on the
        // list underneath.
        val snackbar = SnackbarHostState()
        compose.setContent {
            MailcraneTheme {
                RuleEditor(
                    draft = RuleDraft(name = "Old"),
                    folders = emptyList(),
                    onChange = {},
                    onSave = {},
                    onCancel = {},
                    snackbar = snackbar,
                )
                LaunchedEffect(Unit) { snackbar.showSnackbar("Pick another folder") }
            }
        }
        compose.onNodeWithText("Pick another folder").assertIsDisplayed()
    }

    @Test
    fun eachEditorSwitchIsOneToggleNamedByItsLabel() {
        // #593: the label and the Switch were two nodes, so TalkBack said "Switch, on" without saying which.
        var draft by mutableStateOf(RuleDraft(name = "Old"))
        compose.setContent {
            MailcraneTheme {
                RuleEditor(draft = draft, folders = emptyList(), onChange = { draft = it }, onSave = {}, onCancel = {})
            }
        }
        val isSwitch = SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.Switch)
        compose.onAllNodes(isSwitch).assertCountEquals(3)
        for ((label, value) in listOf<Pair<String, (RuleDraft) -> Boolean>>(
            "Don’t run later rules on it" to { it.stopProcessing },
            "Only this account" to { it.thisAccountOnly },
            "On" to { it.enabled },
        )) {
            val before = value(draft)
            compose
                .onNode(hasText(label) and isSwitch)
                .performScrollTo()
                .assertIsToggleable()
            // A tap on the label toggles it.
            compose.onNodeWithText(label).performClick()
            assertEquals(label, !before, value(draft))
        }
    }

    @Test
    fun runNowWaitsForASaveAndSaysSo() {
        // #1391: with unsaved edits Run now would run the saved rule, not the one on screen.
        var blocked by mutableStateOf<Int?>(R.string.rules_run_now_save_first)
        var ran = 0
        compose.setContent {
            MailcraneTheme {
                RuleEditor(
                    draft = RuleDraft(id = 4, name = "Shop"),
                    folders = emptyList(),
                    onChange = {},
                    onSave = {},
                    onCancel = {},
                    onRunNow = { ran++ },
                    runNowBlocked = blocked,
                )
            }
        }
        val hint = "Save your changes, then open the rule again to run it."
        val button = compose.onNode(hasText("Run on the inbox now") and hasClickAction())
        button.performScrollTo().assertIsNotEnabled()
        // TalkBack hears why it can't be used on the button itself, once; the line under it shows it.
        button.assert(SemanticsMatcher.expectValue(SemanticsProperties.StateDescription, hint))
        compose.onNodeWithTag(RUN_NOW_REASON_TAG, useUnmergedTree = true).assertExists()
        compose.onAllNodesWithText(hint, useUnmergedTree = true).assertCountEquals(0)
        button.performClick()
        assertEquals(0, ran)

        blocked = null
        button.assertIsEnabled()
        assertFalse(
            button.fetchSemanticsNode().config.contains(SemanticsProperties.StateDescription),
        )
        compose.onNodeWithTag(RUN_NOW_REASON_TAG, useUnmergedTree = true).assertDoesNotExist()
        button.performClick()
        assertEquals(1, ran)

        // #1391 review: while the rules load, off with nothing said.
        blocked = RUN_NOW_WAIT
        button.assertIsNotEnabled()
        assertFalse(
            button.fetchSemanticsNode().config.contains(SemanticsProperties.StateDescription),
        )
        compose.onNodeWithTag(RUN_NOW_REASON_TAG, useUnmergedTree = true).assertDoesNotExist()
    }
}
