package app.mailcrane.ui.components

import android.app.Activity
import android.app.Application
import android.view.ViewGroup
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.material3.SnackbarDuration
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewmodel.compose.viewModel
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** A view model holding one-off events for its screen, as the list, conversation, message and rules ones do. */
class EventsHolder : ViewModel() {
    val events = PendingEvents<String>()
}

/**
 * One-off events around a rotation (#1149): one handed to the screen in the rotation's frame reaches the new screen,
 * a notice cut short is shown again (at least once), and an event marked "once" is acted on exactly once.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class PendingEventsRotationTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private lateinit var holder: EventsHolder
    private lateinit var snackbar: SnackbarHostState

    /** Every time the screen acted on an event, across screens. */
    private val acted = mutableListOf<String>()

    // One lambda for every setContent, as an activity's onCreate gives on each creation (UndoSendRotationTest).
    private val content: @Composable () -> Unit = { Screen() }

    /** A screen's wiring: notices in an indefinite snackbar; "open:" events (which navigate) exactly once. */
    @Composable
    private fun Screen() {
        holder = viewModel { EventsHolder() }
        val host = remember { SnackbarHostState() }
        snackbar = host
        CollectPending(holder.events, once = { it.startsWith("open:") }) { event ->
            acted += event
            if (!event.startsWith("open:")) host.showSnackbar(event, duration = SnackbarDuration.Indefinite)
        }
        SnackbarHost(host)
    }

    private fun start() {
        compose.activity.setContent(content = content)
        compose.waitForIdle()
    }

    private fun rotate() {
        compose.activityRule.scenario.recreate()
        compose.activityRule.scenario.onActivity { it.setContent(content = content) }
        compose.waitForIdle()
    }

    /**
     * Posts [event] and tears the screen down in the same frame, as a rotation does. The collector runs on
     * Main.immediate, so a notice has already started; the activity is marked as changing configuration, as a real
     * rotation marks it, so the notice is held for the new screen rather than going with this one.
     */
    private fun postAsTheScreenGoes(event: String) {
        compose.activityRule.scenario.onActivity { activity ->
            holder.events.post(event)
            Activity::class.java.getDeclaredField("mChangingConfigurations").run {
                isAccessible = true
                setBoolean(activity, true)
            }
            activity.findViewById<ViewGroup>(android.R.id.content).removeAllViews()
        }
    }

    private fun dismiss() {
        compose.runOnIdle { snackbar.currentSnackbarData?.dismiss() }
        compose.waitForIdle()
    }

    @Test
    fun aNoticePostedAsTheScreenRotatesShowsOnTheNewScreen() {
        start()
        postAsTheScreenGoes("Too late to undo")
        rotate()
        compose.onNodeWithText("Too late to undo").assertExists()
        dismiss()
        assertTrue(
            "shown, so no longer held",
            holder.events.items.value
                .isEmpty(),
        )
    }

    @Test
    fun aNoticeShowingAtARotationShowsAgainOnTheNewScreen() {
        start()
        compose.runOnIdle { holder.events.post("Too late to undo") }
        compose.waitForIdle()
        compose.onNodeWithText("Too late to undo").assertExists()
        rotate()
        compose.onNodeWithText("Too late to undo").assertExists()
        assertEquals("at least once: shown again, not lost", listOf("Too late to undo", "Too late to undo"), acted)
        dismiss()
        compose.onNodeWithText("Too late to undo").assertDoesNotExist()
        assertTrue(
            holder.events.items.value
                .isEmpty(),
        )
    }

    @Test
    fun aNoticeWithNoRotationShowsOnce() {
        start()
        compose.runOnIdle { holder.events.post("Too late to undo") }
        compose.waitForIdle()
        dismiss()
        assertEquals(listOf("Too late to undo"), acted)
        assertTrue(
            holder.events.items.value
                .isEmpty(),
        )
        compose.onNodeWithText("Too late to undo").assertDoesNotExist()
    }

    @Test
    fun noticesShowOneAfterAnotherOldestFirst() {
        start()
        compose.runOnIdle {
            holder.events.post("First")
            holder.events.post("Second")
        }
        compose.waitForIdle()
        compose.onNodeWithText("First").assertExists()
        dismiss()
        compose.onNodeWithText("Second").assertExists()
        dismiss()
        assertEquals(listOf("First", "Second"), acted)
    }

    @Test
    fun anOnceEventPostedAsTheScreenRotatesRunsOnceOnTheNewScreen() {
        start()
        postAsTheScreenGoes("open:next")
        rotate()
        assertEquals(listOf("open:next"), acted)
        assertTrue(
            holder.events.items.value
                .isEmpty(),
        )
    }

    @Test
    fun anOnceEventIsNotRunAgainAfterARotation() {
        start()
        compose.runOnIdle { holder.events.post("open:next") }
        compose.waitForIdle()
        rotate()
        assertEquals("exactly once", listOf("open:next"), acted)
    }

    @Test
    fun aNoticeCutShortByLeavingTheScreenIsNotShownAgainLater() {
        // Another screen opened in the list's place: coming back minutes later, the notice would refer to nothing.
        start()
        compose.runOnIdle { holder.events.post("Too late to undo") }
        compose.waitForIdle()
        compose.onNodeWithText("Too late to undo").assertExists()
        compose.activityRule.scenario.onActivity { activity ->
            activity.findViewById<ViewGroup>(android.R.id.content).removeAllViews()
        }
        compose.waitForIdle()
        assertTrue(
            "gone with the screen",
            holder.events.items.value
                .isEmpty(),
        )
        start()
        compose.onNodeWithText("Too late to undo").assertDoesNotExist()
        assertEquals(listOf("Too late to undo"), acted)
    }

    @Test
    fun nothingIsTakenWhileTheScreenIsStopped() {
        // Taken after the activity saved its state, a navigation could be lost to the next activity (#1149 review).
        start()
        compose.activityRule.scenario.moveToState(Lifecycle.State.CREATED)
        compose.runOnIdle { holder.events.post("open:next") }
        compose.waitForIdle()
        assertEquals("held while stopped", emptyList<String>(), acted)
        assertEquals(1, holder.events.items.value.size)
        compose.activityRule.scenario.moveToState(Lifecycle.State.RESUMED)
        compose.waitForIdle()
        assertEquals(listOf("open:next"), acted)
        assertTrue(
            holder.events.items.value
                .isEmpty(),
        )
    }
}
