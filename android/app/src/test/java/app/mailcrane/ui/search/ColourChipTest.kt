package app.mailcrane.ui.search

import android.app.Application
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertWidthIsEqualTo
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.core.ColourFlag
import app.mailcrane.core.NO_FILTERS
import app.mailcrane.core.SearchFilters
import app.mailcrane.ui.components.colourFlagName
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** #1126: the search Colour chip shows a dot for every chosen colour, and TalkBack names them all. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class ColourChipTest {
    @get:Rule
    val compose = createComposeRule()

    private val context get() = ApplicationProvider.getApplicationContext<Application>()

    private fun name(flag: ColourFlag) = context.getString(colourFlagName(flag))

    private fun show(filters: SearchFilters) {
        compose.setContent { MailcraneTheme { SearchChips(filters, SearchChipActions()) } }
    }

    private fun chosen(vararg flags: ColourFlag) =
        NO_FILTERS.copy(label = flags.first(), labelCount = flags.size.toUInt(), labels = flags.toList())

    private val chip get() = compose.onNodeWithTag("chip-colour")

    private val dots get() = compose.onNodeWithTag("colour-flags", useUnmergedTree = true)

    /** The chip's dot row is as wide as [count] 8 dp dots 2 dp apart, so it draws exactly [count] dots. */
    private fun assertDots(count: Int) = dots.assertWidthIsEqualTo((count * 8 + (count - 1) * 2).dp)

    /** TalkBack's name for several colours: the chip's text first (label in name), then every colour. */
    private fun described(vararg flags: ColourFlag) =
        context.getString(
            R.string.search_chip_colours_described,
            context.getString(R.string.search_chip_colours, flags.size),
            flags.joinToString(", ") { name(it) },
        )

    /** No content description replaces the chip's own text. */
    private fun assertNamedByItsText() =
        assertTrue(
            "the chip's text is its name",
            compose
                .onAllNodes(hasTestTag("chip-colour") and hasContentDescription("", substring = true))
                .fetchSemanticsNodes()
                .isEmpty(),
        )

    @Test
    fun twoColoursShowTwoDotsAndTalkBackNamesBoth() {
        show(chosen(ColourFlag.WORK, ColourFlag.LATER))
        assertDots(2)
        chip.assert(hasContentDescription(described(ColourFlag.WORK, ColourFlag.LATER)))
        chip.assert(hasText(context.getString(R.string.search_chip_colours, 2)))
    }

    @Test
    fun theSpokenNameStartsWithWhatTheChipShows() {
        // Voice Access finds a control by its visible text, so the name must contain it (WCAG 2.5.3).
        show(chosen(ColourFlag.WORK, ColourFlag.LATER))
        val shown = context.getString(R.string.search_chip_colours, 2)
        // The node's own name, not the test's idea of it (#1778 review).
        val spoken =
            chip
                .fetchSemanticsNode()
                .config
                .getOrNull(SemanticsProperties.ContentDescription)
                .orEmpty()
                .firstOrNull()
                .orEmpty()
        assertTrue("\"$spoken\" starts with \"$shown\"", spoken.startsWith(shown))
    }

    @Test
    fun onlyLabelsFilledStillGivesMatchingTextAndDots() {
        // The text and the dots come from the same colours, so they never disagree.
        show(NO_FILTERS.copy(labels = listOf(ColourFlag.WORK, ColourFlag.LATER)))
        assertDots(2)
        chip.assert(hasText(context.getString(R.string.search_chip_colours, 2)))
    }

    @Test
    fun severalColoursWithoutTheirListShowNoSingleDot() {
        // One dot beside "Colours: 2" would claim one colour (#1117 review).
        show(NO_FILTERS.copy(label = ColourFlag.WORK, labelCount = 2u))
        dots.assertDoesNotExist()
        chip.assert(hasText(context.getString(R.string.search_chip_colours, 2)))
    }

    @Test
    fun fiveColoursShowFiveDotsAndNoMore() {
        show(chosen(*ColourFlag.entries.toTypedArray()))
        assertDots(5)
        compose.onNode(hasText("+", substring = true), useUnmergedTree = true).assertDoesNotExist()
        chip.assert(hasContentDescription(described(*ColourFlag.entries.toTypedArray())))
    }

    @Test
    fun oneColourShowsItsDotAndName() {
        show(chosen(ColourFlag.WORK))
        assertDots(1)
        chip.assert(hasText(name(ColourFlag.WORK)))
        assertNamedByItsText()
    }

    @Test
    fun noColourShowsNoDotAndTheChipsName() {
        show(NO_FILTERS)
        dots.assertDoesNotExist()
        chip.assert(hasText(context.getString(R.string.search_chip_colour)))
        assertNamedByItsText()
    }
}
