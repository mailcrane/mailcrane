package app.mailcrane.ui

import android.app.Application
import androidx.compose.material3.Text
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import app.mailcrane.core.StoreCheck
import app.mailcrane.core.StoreCheckCore
import app.mailcrane.ui.theme.MailcraneTheme
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The store opens first at app start, and a failed open says why (#682). */
@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class StoreGateTest {
    @get:Rule
    val compose = createComposeRule()

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    /** Answers each check with the next of [answers] (the last one repeats). */
    private class FakeCheck(
        vararg answers: StoreCheck,
    ) : StoreCheckCore {
        private val queue = answers.toMutableList()
        var checks = 0

        override suspend fun checkStore(): StoreCheck {
            checks++
            return if (queue.size > 1) queue.removeAt(0) else queue.first()
        }
    }

    private fun show(core: FakeCheck) {
        // Made outside the composable, as lint's ViewModelConstructorInComposable asks.
        val viewModel = StoreCheckViewModel(core)
        compose.setContent {
            MailcraneTheme { StoreGate(viewModel) { Text("MAIL HOME") } }
        }
    }

    @Test
    fun anOpenStoreShowsTheMail() {
        show(FakeCheck(StoreCheck.Ok))
        compose.onNodeWithText("MAIL HOME").assertIsDisplayed()
    }

    @Test
    fun outOfSpaceSaysSoAndTryAgainOpensOnceThereIsRoom() {
        val core = FakeCheck(StoreCheck.DiskFull, StoreCheck.Ok)
        show(core)
        compose.onNodeWithText("Your phone is almost out of storage").assertIsDisplayed()
        compose.onAllNodesWithText("MAIL HOME").assertCountEquals(0)
        compose.onNodeWithText("Try again").performClick()
        compose.onNodeWithText("MAIL HOME").assertIsDisplayed()
        assertEquals(2, core.checks)
    }

    @Test
    fun dataFromANewerVersionSaysSoWithoutTryAgain() {
        show(FakeCheck(StoreCheck.NewerSchema(found = 40, supported = 28)))
        compose.onNodeWithText("This data is from a newer Mailcrane").assertIsDisplayed()
        compose.onAllNodesWithText("Try again").assertCountEquals(0)
    }

    @Test
    fun anyOtherFailureIsTheGenericOneWithTryAgain() {
        for (failure in listOf(StoreCheck.Corrupt, StoreCheck.Failed)) {
            val core = FakeCheck(failure, StoreCheck.Ok)
            val vm = StoreCheckViewModel(core)
            assertEquals(failure, vm.state.value)
            vm.retry()
            assertEquals(StoreCheck.Ok, vm.state.value)
        }
        show(FakeCheck(StoreCheck.Failed))
        compose.onNodeWithText("Couldn’t open your mail").assertIsDisplayed()
        compose.onNodeWithText("Try again").assertIsDisplayed()
    }

    @Test
    fun anUnexpectedFailureIsTheGenericScreenNotACrash() {
        // #877 review: a panic in the core or a library that didn't load used to end the app at start.
        val core =
            object : StoreCheckCore {
                override suspend fun checkStore(): StoreCheck = throw IllegalStateException("native failure")
            }
        assertEquals(StoreCheck.Failed, StoreCheckViewModel(core).state.value)
    }
}
