package app.mailcrane.settings

import android.app.Application
import android.view.View
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertThrows
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** [assertAboveKeyboard] sees a field that runs under the keyboard inside a scroll (#2395). */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "w320dp-h480dp")
class ImeInsetsTest {
    @get:Rule
    val compose = createComposeRule()

    /** A window-tall scroll with a spacer of [boxHeight] dp above a 48 dp box tagged "box"; returns the view. */
    private fun scrollWithBox(spacer: Int): View {
        lateinit var view: View
        compose.setContent {
            view = LocalView.current
            CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, 2f)) {
                Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState())) {
                    Spacer(Modifier.height(spacer.dp))
                    BasicTextField(value = "", onValueChange = {}, modifier = Modifier.testTag("box").height(BOX.dp))
                }
            }
        }
        return view
    }

    @Test
    fun aFieldEndingJustAboveTheKeyboardPasses() {
        // Window 480 dp, keyboard top at 288 dp: the box ends at 288.
        val view = scrollWithBox(288 - BOX)
        val keyboardTop = compose.showKeyboard(view)
        compose.assertAboveKeyboard("the box", compose.onNodeWithTag("box"), keyboardTop)
    }

    @Test
    fun aFieldLaidOutUnderTheKeyboardInsideAScrollFails() {
        // Ends at 304 dp, 16 dp under the keyboard's top; the scroll's clip hides that from getBoundsInRoot.
        val view = scrollWithBox(288 + 16 - BOX)
        val keyboardTop = compose.showKeyboard(view)
        assertThrows(AssertionError::class.java) {
            compose.assertAboveKeyboard("the box", compose.onNodeWithTag("box"), keyboardTop)
        }
    }

    @Test
    fun theSlackLetsAnExplicitOverlapPassAndNothingMore() {
        val view = scrollWithBox(288 + 1 - BOX)
        val keyboardTop = compose.showKeyboard(view)
        compose.assertAboveKeyboard("the box", compose.onNodeWithTag("box"), keyboardTop, slack = 1.dp)
        assertThrows(AssertionError::class.java) {
            compose.assertAboveKeyboard("the box", compose.onNodeWithTag("box"), keyboardTop)
        }
    }

    private companion object {
        const val BOX = 48
    }
}
