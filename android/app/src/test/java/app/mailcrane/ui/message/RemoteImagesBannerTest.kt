package app.mailcrane.ui.message

import android.app.Application
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.LayoutDirection
import app.mailcrane.core.ImageTrustOffer
import app.mailcrane.core.TrustKind
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import kotlin.math.abs

/**
 * #1879: the remote-images banner keeps "Show images" beside its label, centred on it, at every text size; the
 * label wraps in what's left. #555: a sender whose mail passed authentication also gets a menu with "Always show
 * images from …".
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need. A common phone width.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB-w360dp-h800dp-xxhdpi")
// Real font measurement, so the label wraps where it would on a phone.
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class RemoteImagesBannerTest {
    @get:Rule
    val compose = createComposeRule()

    private fun show(
        fontScale: Float = 1f,
        direction: LayoutDirection = LayoutDirection.Ltr,
        offer: ImageTrustOffer? = null,
        onLoad: () -> Unit = {},
        onTrust: (TrustKind) -> Unit = {},
    ) = host(fontScale, direction) {
        Box(Modifier.fillMaxWidth()) { RemoteImagesBanner(onLoad, offer, onTrust) }
    }

    private fun host(
        fontScale: Float,
        direction: LayoutDirection,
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

    private fun bounds(text: String): Rect {
        val b = compose.onNodeWithText(text).getUnclippedBoundsInRoot()
        return Rect(b.left.value, b.top.value, b.right.value, b.bottom.value)
    }

    private val label get() = bounds("Remote images are hidden")
    private val button get() = bounds("Show images")

    private fun assertBesideTheLabel(fontScale: Float) {
        show(fontScale)
        val label = label
        val button = button
        assertTrue(
            "centres within 2 dp at $fontScale: $label, $button",
            abs(label.center.y - button.center.y) <= 2f,
        )
        assertTrue("the button is on the label's line at $fontScale: $label, $button", button.top < label.bottom)
        assertTrue("the button is after the label at $fontScale: $label, $button", button.left >= label.right)
        // The button draws 40 dp tall; its touch target is the 48 dp minimum around it.
        val node = compose.onNodeWithText("Show images").fetchSemanticsNode()
        val touch =
            with(node.layoutInfo.density) {
                node.touchBoundsInRoot.height
                    .toDp()
                    .value
            }
        assertTrue("a 48 dp touch target at $fontScale: $touch", touch >= 48f - 0.5f)
    }

    @Test
    fun remoteImagesBannerKeepsTheButtonBesideTheLabelAtNormalText() = assertBesideTheLabel(1f)

    @Test
    fun remoteImagesBannerKeepsTheButtonBesideTheLabelAtLargerText() = assertBesideTheLabel(1.3f)

    @Test
    fun remoteImagesBannerKeepsTheButtonBesideTheLabelAtLargestText() = assertBesideTheLabel(2f)

    @Test
    fun remoteImagesBannerMirrorsInRightToLeft() {
        show(direction = LayoutDirection.Rtl)
        val label = label
        val button = button
        assertTrue("the button is left of the label: $label, $button", button.right <= label.left)
        assertTrue("centres within 2 dp: $label, $button", abs(label.center.y - button.center.y) <= 2f)
    }

    @Test
    fun remoteImagesBannerShowImagesLoadsThem() {
        var loads = 0
        show(onLoad = { loads++ })
        compose.onNodeWithText("Show images").performClick()
        assertEquals(1, loads)
    }

    @Test
    fun remoteImagesBannerWithoutAnOfferHasNoMenu() {
        show()
        compose.onNodeWithTag(REMOTE_IMAGES_MENU).assertDoesNotExist()
    }

    @Test
    fun remoteImagesBannerMenuTrustsTheAddressOrTheDomain() {
        val chosen = mutableListOf<TrustKind>()
        show(offer = ImageTrustOffer("ana@example.org", "example.org"), onTrust = { chosen += it })
        compose.onNodeWithContentDescription("More image options").performClick()
        compose.onNodeWithText("Always show images from ana@example.org").performClick()
        compose.onNodeWithContentDescription("More image options").performClick()
        compose.onNodeWithText("Always show images from anyone at example.org").performClick()
        assertEquals(listOf(TrustKind.ADDRESS, TrustKind.DOMAIN), chosen)
    }

    @Test
    fun remoteImagesBannerWithTheMenuStillKeepsTheButtonBesideTheLabelAtLargestText() {
        show(fontScale = 2f, offer = ImageTrustOffer("ana@example.org", "example.org"))
        val label = label
        val button = button
        assertTrue("centres within 2 dp: $label, $button", abs(label.center.y - button.center.y) <= 2f)
        assertTrue("the button is after the label: $label, $button", button.left >= label.right)
        // The button wraps its own text instead, so the label keeps room for whole words (#555 self-review).
        assertTrue("the label keeps 120 dp: $label", label.width >= 120f)
    }

    @Test
    fun remoteImagesBannerOffersOneEntryWhenTheAddressIsTheDomain() {
        show(offer = ImageTrustOffer("example.org", "example.org"))
        compose.onNodeWithContentDescription("More image options").performClick()
        compose.onAllNodesWithText("Always show images", substring = true).assertCountEquals(1)
    }
}
