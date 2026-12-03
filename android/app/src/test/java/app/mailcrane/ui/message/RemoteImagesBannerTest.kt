package app.mailcrane.ui.message

import android.app.Application
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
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
    ) = host(fontScale, direction) {
        Box(Modifier.width(width)) { RemoteImagesBanner(onLoadRemoteImages = {}) }
    }

    private fun host(
        fontScale: Float = 1f,
        direction: LayoutDirection = LayoutDirection.Ltr,
        content: @Composable () -> Unit,
    ) = compose.setContent {
        val density = LocalDensity.current
        CompositionLocalProvider(
            LocalDensity provides Density(density.density, fontScale),
            LocalLayoutDirection provides direction,
        ) {
            MailcraneTheme { content() }
        }
    }

    /**
     * The banner in a horizontal scroll, so its width is unbounded, with a minimum of [minWidth]. The Box passes
     * that minimum on to the banner (`propagateMinConstraints`); a plain Box would loosen it to 0.
     */
    private fun showInHorizontalScroll(
        minWidth: Dp,
        direction: LayoutDirection = LayoutDirection.Ltr,
    ) = host(direction = direction) {
        Row(Modifier.horizontalScroll(rememberScrollState())) {
            Box(Modifier.widthIn(min = minWidth).testTag(HOST), propagateMinConstraints = true) {
                RemoteImagesBanner(onLoadRemoteImages = {})
            }
        }
    }

    private fun bounds(text: String): Rect {
        val b = compose.onNodeWithText(text).getUnclippedBoundsInRoot()
        return Rect(b.left.value, b.top.value, b.right.value, b.bottom.value)
    }

    // Unclipped: in the horizontal scroll the banner runs past the 800 dp screen, and clipped bounds would stop
    // at its edge.
    private fun hostBounds(): Rect {
        val b = compose.onNodeWithTag(HOST).getUnclippedBoundsInRoot()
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

    @Test
    fun horizontalScrollWithAWiderMinimumPutsTheButtonAtTheEnd() {
        showInHorizontalScroll(900.dp)
        val label = label
        val button = button
        val host = hostBounds()
        assertTrue("the button is on the label's line: $label, $button", button.top < label.bottom)
        // The banner's 16 dp margin and 8 dp end padding.
        assertEquals("the button ends the 900 dp line", host.left + 900f - 16f - 8f, button.right, 0.5f)
    }

    @Test
    fun horizontalScrollWithAWiderMinimumInRightToLeftPutsTheButtonAtTheLeftEnd() {
        showInHorizontalScroll(900.dp, direction = LayoutDirection.Rtl)
        val label = label
        val button = button
        val host = hostBounds()
        assertTrue("the button is on the label's line: $label, $button", button.top < label.bottom)
        assertEquals("the button sits at the banner's (left) end", host.left + 16f + 8f, button.left, 0.5f)
    }

    @Test
    fun horizontalScrollWithNoMinimumTakesTheOneLineWidth() {
        showInHorizontalScroll(0.dp)
        val label = label
        val button = button
        val host = hostBounds()
        assertTrue("the button is on the label's line: $label, $button", button.top < label.bottom)
        assertTrue("the button is after the label: $label, $button", button.left >= label.right)
        assertTrue("the button follows the label: $label, $button", button.left - label.right < 1f)
        assertEquals("the banner is its one-line width", host.right - 16f - 8f, button.right, 0.5f)
    }

    @Test
    fun minIntrinsicHeightFollowsTheOneLinePathWhenItFits() {
        assertEquals(bannerHeight(700.dp, null), bannerHeight(700.dp, IntrinsicSize.Min), 0.5f)
    }

    @Test
    fun minIntrinsicHeightFollowsTheWrappedPathWhenItDoesNotFit() {
        assertEquals(bannerHeight(320.dp, null), bannerHeight(320.dp, IntrinsicSize.Min), 0.5f)
    }

    @Test
    fun maxIntrinsicHeightFollowsTheOneLinePathWhenItFits() {
        assertEquals(bannerHeight(700.dp, null), bannerHeight(700.dp, IntrinsicSize.Max), 0.5f)
    }

    @Test
    fun maxIntrinsicHeightFollowsTheWrappedPathWhenItDoesNotFit() {
        assertEquals(bannerHeight(320.dp, null), bannerHeight(320.dp, IntrinsicSize.Max), 0.5f)
    }

    private var intrinsicHeight by mutableStateOf<IntrinsicSize?>(null)
    private var heightContentSet = false

    /**
     * The banner's height at [width], in a plain Box ([intrinsic] null) or one sized by `height(intrinsic)`. One
     * composition per test, so the second call switches the same content rather than setting it again.
     */
    private fun bannerHeight(
        width: Dp,
        intrinsic: IntrinsicSize?,
    ): Float {
        if (!heightContentSet) {
            heightContentSet = true
            host {
                val size = intrinsicHeight?.let { Modifier.height(it) } ?: Modifier
                Box(Modifier.width(width).then(size).testTag(HOST)) { RemoteImagesBanner(onLoadRemoteImages = {}) }
            }
        }
        intrinsicHeight = intrinsic
        compose.waitForIdle()
        return hostBounds().height
    }

    @Test
    fun minIntrinsicWidthWrapsTheLabelButKeepsTheWholeButton() {
        host { Box(Modifier.width(IntrinsicSize.Min).testTag(HOST)) { RemoteImagesBanner(onLoadRemoteImages = {}) } }
        val label = label
        val button = button
        val host = hostBounds()
        assertTrue("narrower than one line, so the button wraps: $label, $button", button.top >= label.bottom)
        // The row inside the banner: the 16 dp margins and the 16 + 8 dp padding.
        assertTrue("the whole button fits: $host, $button", host.width - 32f - 24f >= button.width - 0.5f)
        assertTrue("the button stays inside the banner: $host, $button", button.right <= host.right - 16f + 0.5f)
    }

    @Test
    fun maxIntrinsicWidthIsTheOneLineWidth() {
        host { Box(Modifier.width(IntrinsicSize.Max).testTag(HOST)) { RemoteImagesBanner(onLoadRemoteImages = {}) } }
        val label = label
        val button = button
        val host = hostBounds()
        assertTrue("the button is on the label's line: $label, $button", button.top < label.bottom)
        assertTrue("the button follows the label: $label, $button", button.left - label.right in 0f..1f)
        assertEquals("the button ends the line", host.right - 16f - 8f, button.right, 0.5f)
    }

    private companion object {
        const val HOST = "host"
    }
}
