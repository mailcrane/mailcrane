package app.mailcrane.ui.message

import android.app.Application
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.width
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * #1278: the remote-images banner's label and "Load remote images" share a line when they fit; when they
 * don't, the button sits under the label at the end of the banner, never at its start with its text indented
 * past the label.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class RemoteImagesBannerTest {
    @get:Rule
    val compose = createComposeRule()

    private fun show(width: Dp) =
        compose.setContent {
            MailcraneTheme { Box(Modifier.width(width)) { RemoteImagesBanner(onLoadRemoteImages = {}) } }
        }

    private fun bounds(text: String): Rect {
        val b = compose.onNodeWithText(text).getBoundsInRoot()
        return Rect(b.left.value, b.top.value, b.right.value, b.bottom.value)
    }

    @Test
    fun wideBannerPutsTheLabelAndTheButtonOnOneLine() {
        show(700.dp)
        val label = bounds("Remote images are hidden")
        val button = bounds("Load remote images")
        assertTrue("the button is on the label's line: $label, $button", button.top < label.bottom)
        assertTrue("the button is after the label: $label, $button", button.left >= label.right)
        // The banner's 16 dp margin and 8 dp end padding.
        assertEquals("the button ends the line", 700f - 16f - 8f, button.right, 0.5f)
    }

    @Test
    fun narrowBannerPutsTheButtonUnderTheLabelAtTheEnd() {
        // A phone's width, where the two don't fit side by side (the maintainer's report).
        show(320.dp)
        val label = bounds("Remote images are hidden")
        val button = bounds("Load remote images")
        assertTrue("the button is under the label: $label, $button", button.top >= label.bottom)
        assertEquals("the button sits at the banner's end", 320f - 16f - 8f, button.right, 0.5f)
        assertTrue("the button isn't at the start, indented past the label: $label, $button", button.left > label.left)
    }
}
