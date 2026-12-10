package app.mailcrane.ui.compose

import android.app.Application
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.width
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusManager
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.click
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.DpRect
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
 * #1304: on a 411 dp wide phone the To row went two lines tall after one short recipient, with the label centred
 * between the chip and an empty line. The row now stays one line until the chips fill it, and the label and the
 * Cc/Bcc toggle sit on the first line. Real text measurement (native graphics), sizes from the design: a 48 dp line.
 */
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB-w411dp-h914dp")
class RecipientFieldLayoutTest {
    @get:Rule
    val compose = createComposeRule()

    private lateinit var focusManager: FocusManager

    @Test
    fun oneShortRecipientKeepsTheRowOneLine() {
        show(
            "empty" to RecipientFieldState(),
            "one" to RecipientFieldState(chips = listOf(chip("test@example.org"))),
        )
        assertClose(heightOf("empty"), heightOf("one"))
    }

    @Test
    fun theLabelAndTheToggleStayOnTheFirstLine() {
        val many = (1..5).map { chip("person$it@example.org") }
        show("one" to RecipientFieldState(chips = many.take(1)), "many" to RecipientFieldState(chips = many))
        for (tag in listOf("one", "many")) {
            val firstChip = bounds(inRow(tag, many[0].label))
            val label = bounds(inRow(tag, "To"))
            val toggle = bounds(inRow(tag, "Cc/Bcc"))
            for ((name, it) in listOf("label" to label, "toggle" to toggle)) {
                val centre = (it.top + it.bottom) / 2
                assertTrue(
                    "$tag: $name centre $centre in ${firstChip.top}..${firstChip.bottom}",
                    centre >= firstChip.top - 1.dp && centre <= firstChip.bottom + 1.dp,
                )
            }
        }
        // Five chips do wrap: the test would prove nothing on one line.
        assertTrue(heightOf("many") > heightOf("one") + 40.dp)
    }

    @Test
    fun aFocusedFieldHasTypingRoomAndGivesItBackWhenLeftEmpty() {
        show("empty" to RecipientFieldState(), "one" to RecipientFieldState(chips = listOf(chip("test@example.org"))))
        field("one").performSemanticsAction(SemanticsActions.RequestFocus)
        compose.waitForIdle()
        field("one").assertIsFocused()
        val focused = bounds(field("one"))
        assertTrue("focused width ${focused.right - focused.left}", focused.right - focused.left >= 96.dp - 1.dp)
        compose.runOnIdle { focusManager.clearFocus() }
        compose.waitForIdle()
        assertClose(heightOf("empty"), heightOf("one"))
    }

    @Test
    fun aTapRightOfTheChipFocusesTheField() {
        show("one" to RecipientFieldState(chips = listOf(chip("test@example.org"))))
        val chipBounds = bounds(inRow("one", "test@example.org"))
        val toggle = bounds(inRow("one", "Cc/Bcc"))
        val row = compose.onNodeWithTag("one")
        val rowBounds = bounds(row)
        // Halfway between the chip and the toggle, level with the chip.
        val x = (chipBounds.right + toggle.left) / 2 - rowBounds.left
        val y = (chipBounds.top + chipBounds.bottom) / 2 - rowBounds.top
        row.performTouchInput { click(Offset(x.toPx(), y.toPx())) }
        compose.waitForIdle()
        field("one").assertIsFocused()
    }

    private fun chip(address: String) = RecipientChip(address, "", address, null)

    private fun show(vararg rows: Pair<String, RecipientFieldState>) =
        compose.setContent {
            focusManager = LocalFocusManager.current
            MailcraneTheme {
                Column(Modifier.width(411.dp)) {
                    rows.forEach { (tag, state) -> RecipientRow(tag, state) }
                }
            }
        }

    @Composable
    private fun RecipientRow(
        tag: String,
        state: RecipientFieldState,
    ) {
        RecipientField(
            label = "To",
            state = state,
            onInput = {},
            onCommit = {},
            onRemove = {},
            onBackspaceWhenEmpty = {},
            modifier = Modifier.testTag(tag),
            // As the To row has it: the Cc/Bcc toggle.
            trailing = { TextButton(onClick = {}) { Text("Cc/Bcc") } },
        )
    }

    private fun field(tag: String) = compose.onNode(hasTestAncestor(tag) and hasSetTextAction())

    private fun hasTestAncestor(tag: String) = hasAnyAncestor(hasTestTag(tag))

    /** A text node itself (not the chip or button it is merged into) in one of the rows. */
    private fun inRow(
        tag: String,
        text: String,
    ) = compose.onNode(hasTestAncestor(tag) and hasText(text), useUnmergedTree = true)

    private fun bounds(node: SemanticsNodeInteraction): DpRect = node.getUnclippedBoundsInRoot()

    private fun heightOf(tag: String): Dp = bounds(compose.onNodeWithTag(tag)).let { it.bottom - it.top }

    private fun assertClose(
        expected: Dp,
        actual: Dp,
    ) = assertEquals(expected.value, actual.value, 1f)
}
