package app.mailcrane.settings

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewmodel.compose.viewModel
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** A view model that remembers whether it was cleared. */
class PageProbe : ViewModel() {
    var cleared = false

    override fun onCleared() {
        cleared = true
    }
}

/**
 * An account page's view models (#500, #518): kept across a rotation, cleared when the page closes, so the next
 * opening, even for a reused account id, starts fresh.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class PageViewModelsTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val seen = mutableListOf<PageProbe>()
    private var open by mutableStateOf(true)

    // One lambda for every setContent, as an activity's onCreate gives on each creation: the store is found
    // again by its call site's composite key, which another lambda would change.
    private val content: @Composable () -> Unit = { Page() }

    @Composable
    private fun Page() {
        if (open) {
            PageViewModels(accountId = 5) {
                val probe: PageProbe = viewModel()
                if (seen.lastOrNull() !== probe) seen += probe
            }
        }
    }

    @Test
    fun aRotationKeepsThePagesViewModels() {
        compose.activity.setContent(content = content)
        compose.waitForIdle()
        compose.activityRule.scenario.recreate()
        compose.activityRule.scenario.onActivity { it.setContent(content = content) }
        compose.waitForIdle()
        assertTrue("seen ${seen.size}", seen.isNotEmpty())
        assertSame("the same view model after the rotation", seen.first(), seen.last())
        assertFalse(seen.first().cleared)
    }

    @Test
    fun closingThePageClearsItsViewModels() {
        compose.activity.setContent(content = content)
        compose.waitForIdle()
        val first = seen.single()
        open = false
        compose.waitForIdle()
        assertTrue("cleared when the page closed", first.cleared)
        open = true
        compose.waitForIdle()
        assertNotSame("the next opening starts fresh", first, seen.last())
    }
}
