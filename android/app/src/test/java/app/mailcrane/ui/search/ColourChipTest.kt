package app.mailcrane.ui.search

import android.app.Application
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

    private fun described(vararg flags: ColourFlag) =
        context.getString(R.string.search_chip_colours_described, flags.joinToString(", ") { name(it) })

    @Test
    fun twoColoursShowTwoDotsAndTalkBackNamesBoth() {
        show(chosen(ColourFlag.WORK, ColourFlag.LATER))
        assertDots(2)
        chip.assert(hasContentDescription(described(ColourFlag.WORK, ColourFlag.LATER)))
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
        chip.assert(hasContentDescription(described(ColourFlag.WORK)))
    }

    @Test
    fun noColourShowsNoDotAndTheChipsName() {
        show(NO_FILTERS)
        dots.assertDoesNotExist()
        chip.assert(hasText(context.getString(R.string.search_chip_colour)))
        assertTrue(
            "no colour to name",
            compose
                .onAllNodes(hasTestTag("chip-colour") and hasContentDescription("", substring = true))
                .fetchSemanticsNodes()
                .isEmpty(),
        )
    }
}
