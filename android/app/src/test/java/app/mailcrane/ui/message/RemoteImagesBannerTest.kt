package app.mailcrane.ui.message

import android.app.Application
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/**
 * #1278: the remote-images banner's label and "Load remote images" share a line when they fit; when they
 * don't, the button sits under the label at the end of the banner, never at its start with its text indented
 * past the label. At large text the label keeps the whole width (#995).
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need. A screen wide enough
// for the widest banner below; Robolectric's default is narrower than any current phone.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB-w800dp-h900dp")
// Real font measurement, so "fits on one line" means what it would on a phone.
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class RemoteImagesBannerTest {
    @get:Rule
    val compose = createComposeRule()

    private fun show(
        width: Dp,
        fontScale: Float = 1f,
        direction: LayoutDirection = LayoutDirection.Ltr,
    ) = compose.setContent {
        val density = LocalDensity.current
        CompositionLocalProvider(
            LocalDensity provides Density(density.density, fontScale),
            LocalLayoutDirection provides direction,
        ) {
            MailcraneTheme { Box(Modifier.width(width)) { RemoteImagesBanner(onLoadRemoteImages = {}) } }
        }
    }

    private fun bounds(text: String): Rect {
        val b = compose.onNodeWithText(text).getBoundsInRoot()
        return Rect(b.left.value, b.top.value, b.right.value, b.bottom.value)
    }

    private val label get() = bounds("Remote images are hidden")
    private val button get() = bounds("Load remote images")

    @Test
    fun wideBannerPutsTheLabelAndTheButtonOnOneLine() {
        show(700.dp)
        val label = label
        val button = button
        assertTrue("the button is on the label's line: $label, $button", button.top < label.bottom)
        assertTrue("the button is after the label: $label, $button", button.left >= label.right)
        // The banner's 16 dp margin and 8 dp end padding.
        assertEquals("the button ends the line", 700f - 16f - 8f, button.right, 0.5f)
    }

    @Test
    fun narrowBannerPutsTheButtonUnderTheLabelAtTheEnd() {
        // Narrower than a phone's banner, so the two never fit side by side (the maintainer's report).
        show(320.dp)
        val label = label
        val button = button
        assertTrue("the button is under the label: $label, $button", button.top >= label.bottom)
        assertEquals("the button sits at the banner's end", 320f - 16f - 8f, button.right, 0.5f)
        assertTrue("the button isn't at the start, indented past the label: $label, $button", button.left > label.left)
    }

    @Test
    fun largeTextKeepsTheLabelWholeWidthAndTheButtonInsideTheBanner() {
        show(360.dp, fontScale = 2f)
        val label = label
        val button = button
        assertTrue("the button is under the label: $label, $button", button.top >= label.bottom)
        // The label may use the whole row: 360 dp less the 16 dp margins and the 16 + 8 dp padding.
        assertTrue("the label isn't squeezed into a column: $label", label.width > (360f - 32f - 24f) * 0.6f)
        assertTrue("the button stays inside the banner: $button", button.left >= 16f && button.right <= 360f - 16f)
    }

    @Test
    fun rightToLeftMirrorsTheWrappedButtonToTheLeft() {
        show(320.dp, direction = LayoutDirection.Rtl)
        val label = label
        val button = button
        assertTrue("the button is under the label: $label, $button", button.top >= label.bottom)
        // In RTL the end padding (8 dp) is on the left, after the 16 dp margin.
        assertEquals("the button sits at the banner's (left) end", 16f + 8f, button.left, 0.5f)
    }
}
