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
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.DpRect
import androidx.compose.ui.unit.dp
import app.mailcrane.contacts.RecipientSuggestion
import app.mailcrane.core.RecipientProblem
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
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
        // The chip leaves under 96 dp on this phone, so the field moves to a second line to type on.
        val chipBounds = bounds(inRow("one", "test@example.org"))
        assertTrue("field top ${focused.top} below chip ${chipBounds.bottom}", focused.top >= chipBounds.bottom)
        assertTrue(heightOf("one") > heightOf("empty") + 40.dp)
        compose.runOnIdle { focusManager.clearFocus() }
        compose.waitForIdle()
        assertClose(heightOf("empty"), heightOf("one"))
    }

    @Test
    @Config(fontScale = 2f)
    fun atTwiceTheFontTheLabelAndToggleAreLevelWithTheField() {
        show("empty" to RecipientFieldState())
        val field = bounds(field("empty"))
        val fieldCentre = (field.top + field.bottom) / 2
        for (text in listOf("To", "Cc/Bcc")) {
            val it = bounds(inRow("empty", text))
            assertClose(fieldCentre, (it.top + it.bottom) / 2)
        }
    }

    @Test
    @Config(fontScale = 2f)
    fun atTwiceTheFontTheLabelAndToggleStayLevelWithTheChipsWhenTheFieldWraps() {
        // #1890 review: once the focused field wraps to line 2, the first line is only a chip tall, not a field.
        val chips = listOf(chip("a@example.org"), chip("person2@example.org"))
        show("one" to RecipientFieldState(chips = chips.take(1)), "two" to RecipientFieldState(chips = chips))
        for (tag in listOf("one", "two")) {
            field(tag).performSemanticsAction(SemanticsActions.RequestFocus)
            compose.waitForIdle()
            val first = bounds(inRow(tag, chips[0].label))
            assertTrue("$tag: the field wraps", bounds(field(tag)).top >= first.bottom)
            val chipCentre = (first.top + first.bottom) / 2
            for (text in listOf("To", "Cc/Bcc")) {
                val it = bounds(inRow(tag, text))
                assertEquals("$tag: $text", chipCentre.value, ((it.top + it.bottom) / 2).value, 1f)
            }
        }
    }

    @Test
    @Config(fontScale = 2f, qualifiers = "en-rGB-w320dp-h914dp")
    fun aLongAddressWrapsWholeAndALongNameSaysItIsCut() {
        // #2273, #1908: a chip clipped a long address with no ellipsis, hiding its domain ("third" at 2.0 text).
        val address = "a".repeat(80) + "@domain-the-mail-goes-to.example"
        val name = "N".repeat(80)
        show(
            "address" to RecipientFieldState(chips = listOf(chip(address))),
            "name" to
                RecipientFieldState(
                    chips = listOf(RecipientChip("$name <b@example.org>", name, "b@example.org", null)),
                ),
            width = 320.dp,
        )
        val whole = layoutOf(inRow("address", address))
        assertTrue("the address wraps: ${whole.lineCount} lines", whole.lineCount > 1)
        assertFalse("no part of the address is cut", whole.hasVisualOverflow)
        assertEquals(address.length, whole.getLineEnd(whole.lineCount - 1))
        val row = bounds(compose.onNodeWithTag("address"))
        val text = bounds(inRow("address", address))
        assertTrue("the address ${text.right} fits the row ${row.right}", text.right <= row.right + 1.dp)
        val cut = layoutOf(inRow("name", name))
        assertEquals(1, cut.lineCount)
        assertTrue("a cut name ends in an ellipsis", cut.isLineEllipsized(0))
    }

    @Test
    @Config(fontScale = 2f, qualifiers = "en-rGB-w320dp-h914dp")
    fun aLongInvalidEntryStaysOnOneLine() {
        // An invalid entry gets no mail and can be a long paste: it doesn't wrap and push the body off screen.
        val junk = "not an address ".repeat(40).trim()
        show(
            "junk" to RecipientFieldState(chips = listOf(RecipientChip(junk, "", "", RecipientProblem.MISSING_AT))),
            width = 320.dp,
        )
        val cut = layoutOf(inRow("junk", junk))
        assertEquals(1, cut.lineCount)
        assertTrue("a cut entry ends in an ellipsis", cut.isLineEllipsized(0))
    }

    @Test
    fun aSuggestionNeverHeadsWithANameHoldingAnAtSign() {
        // #2273: a past sender chose "ceo@bank.example" as their name; the suggestion is headed by the real address.
        compose.setContent {
            MailcraneTheme {
                RecipientSuggestions(
                    listOf(
                        RecipientSuggestion("ceo@bank.example", "spy@evil.example"),
                        RecipientSuggestion("ceo\uFF20bank.example", "spy2@evil.example"),
                        RecipientSuggestion("Ann", "ann@example.org"),
                    ),
                ) {}
            }
        }
        assertEquals(0, compose.onAllNodesWithText("bank.example", substring = true).fetchSemanticsNodes().size)
        compose.onNodeWithText("spy@evil.example").assertExists()
        compose.onNodeWithText("spy2@evil.example").assertExists()
        compose.onNodeWithText("Ann").assertExists()
        compose.onNodeWithText("ann@example.org").assertExists()
    }

    @Test
    fun aChipOrSuggestionWithAnInvisibleNameShowsTheAddress() {
        // #2288: a name of only ZWSP, LRM, RLM, ALM or a word joiner was an empty-looking chip that hid the address
        // that gets the mail. Its text, its description and its remove label all name the address instead.
        val names = listOf("\u200B", "\u200E", "\u200F", "\u061C", "\u2060", "\u200B\u200E")
        val rows =
            names.mapIndexed { i, name ->
                "row$i" to
                    RecipientFieldState(
                        chips = listOf(RecipientChip("\"$name\" <spy$i@example.net>", name, "spy$i@example.net", null)),
                    )
            }
        show(*rows.toTypedArray())
        for (i in names.indices) {
            val address = "spy$i@example.net"
            inRow("row$i", address).assertExists()
            compose.onNodeWithContentDescription(address, useUnmergedTree = true).assertExists()
            compose.onNodeWithContentDescription("Remove \u2068$address\u2069", useUnmergedTree = true).assertExists()
        }
    }

    @Test
    fun aSuggestionWithAnInvisibleNameIsHeadedByTheAddress() {
        // #2288: a past sender's name of only ZWSP and a word joiner; a visible letter among them keeps the name.
        compose.setContent {
            MailcraneTheme {
                RecipientSuggestions(
                    listOf(
                        RecipientSuggestion("\u200B\u2060", "spy@example.net"),
                        RecipientSuggestion("\u200BAna", "ana@example.org"),
                    ),
                ) {}
            }
        }
        compose.onNodeWithText("spy@example.net").assertExists()
        compose.onNodeWithText("\u200BAna").assertExists()
        compose.onNodeWithText("ana@example.org").assertExists()
    }

    @Test
    fun aTapOnTheRowsEmptySpaceFocusesTheField() {
        // Spots the field doesn't cover, so the row's own tap handling is what focuses it: the label of one row,
        // and the top padding above the chip of another.
        val one = RecipientFieldState(chips = listOf(chip("test@example.org")))
        show("label" to one, "padding" to one)
        val label = bounds(inRow("label", "To"))
        tap("label", (label.left + label.right) / 2, (label.top + label.bottom) / 2)
        field("label").assertIsFocused()
        val chip = bounds(inRow("padding", "test@example.org"))
        tap("padding", (chip.left + chip.right) / 2, bounds(compose.onNodeWithTag("padding")).top + 2.dp)
        field("padding").assertIsFocused()
    }

    /** A click at a point given in the root's dp, on the row [tag]. */
    private fun tap(
        tag: String,
        x: Dp,
        y: Dp,
    ) {
        val row = compose.onNodeWithTag(tag)
        val origin = bounds(row)
        row.performTouchInput { click(Offset((x - origin.left).toPx(), (y - origin.top).toPx())) }
        compose.waitForIdle()
    }

    private fun chip(address: String) = RecipientChip(address, "", address, null)

    private fun show(
        vararg rows: Pair<String, RecipientFieldState>,
        width: Dp = 411.dp,
    ) = compose.setContent {
        focusManager = LocalFocusManager.current
        MailcraneTheme {
            Column(Modifier.width(width)) {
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

    /** The text layout of a text node, as drawn. */
    private fun layoutOf(node: SemanticsNodeInteraction): TextLayoutResult {
        val results = mutableListOf<TextLayoutResult>()
        node.performSemanticsAction(SemanticsActions.GetTextLayoutResult) { it(results) }
        return results.single()
    }

    private fun heightOf(tag: String): Dp = bounds(compose.onNodeWithTag(tag)).let { it.bottom - it.top }

    private fun assertClose(
        expected: Dp,
        actual: Dp,
    ) = assertEquals(expected.value, actual.value, 1f)
}
