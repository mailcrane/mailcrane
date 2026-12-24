package app.mailcrane.ui.conversation

import android.app.Activity
import android.app.Application
import android.view.ViewGroup
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import app.mailcrane.settings.FakeAppSettings
import app.mailcrane.ui.messagelist.TestUndoClock
import app.mailcrane.ui.messagelist.UndoHandOff
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * #1383 QA (row 5): a rotation or theme change tears the conversation screen down without closing it, so the folds
 * revealed (and the cards expanded) stay; a real close still resets them.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class ConversationRotationTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val vm =
        ConversationViewModel(FakeThreadCore(), FakeAppSettings(), THREAD, TestUndoClock(), UndoHandOff())

    private fun show(activity: ComponentActivity) {
        activity.setContent {
            MailcraneTheme {
                ConversationScreen(
                    threadId = THREAD,
                    title = "Lunch",
                    onBack = {},
                    onOpenMessage = {},
                    viewModel = vm,
                    expandedBody = {},
                )
            }
        }
    }

    /** Tears the screen down as a configuration change does, then shows it again on the same view model. */
    private fun tearDown(changingConfigurations: Boolean) {
        compose.activityRule.scenario.onActivity { activity ->
            Activity::class.java.getDeclaredField("mChangingConfigurations").run {
                isAccessible = true
                setBoolean(activity, changingConfigurations)
            }
            activity.findViewById<ViewGroup>(android.R.id.content).removeAllViews()
        }
        compose.waitForIdle()
        compose.activityRule.scenario.onActivity { activity ->
            Activity::class.java.getDeclaredField("mChangingConfigurations").run {
                isAccessible = true
                setBoolean(activity, false)
            }
            show(activity)
        }
        compose.waitForIdle()
    }

    @Test
    fun aRotationKeepsTheRevealedFolds() {
        compose.activityRule.scenario.onActivity(::show)
        compose.waitForIdle()
        compose.runOnIdle { vm.revealFold(listOf(1L)) }
        tearDown(changingConfigurations = true)
        assertEquals(setOf(1L), vm.revealedFolds.value)
    }

    @Test
    fun aRealCloseStillResetsThem() {
        compose.activityRule.scenario.onActivity(::show)
        compose.waitForIdle()
        compose.runOnIdle { vm.revealFold(listOf(1L)) }
        tearDown(changingConfigurations = false)
        assertTrue(vm.revealedFolds.value.isEmpty())
    }

    /** #1869: a card on before a rotation but not composed after it is back when it comes on later. */
    @Test
    fun aCardNotComposedAfterARotationReadsAgainWhenBack() {
        compose.activityRule.scenario.onActivity(::show)
        compose.waitForIdle()
        // Card 99 is not in the conversation, so it is never composed again: it stands for one scrolled off.
        compose.runOnIdle { assertTrue(vm.cardOn(99L)) }
        tearDown(changingConfigurations = true)
        compose.runOnIdle {
            assertTrue("not composed after the rotation: back", vm.cardOn(99L))
        }
    }
}
