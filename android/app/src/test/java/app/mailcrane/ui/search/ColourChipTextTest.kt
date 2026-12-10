package app.mailcrane.ui.search

import app.mailcrane.R
import app.mailcrane.core.ColourFlag
import app.mailcrane.core.NO_FILTERS
import org.junit.Assert.assertEquals
import org.junit.Test

/** #1059 item 4: the Colour chip's text for none, one and several colours. */
class ColourChipTextTest {
    @Test
    fun noColourIsTheChipsName() {
        assertEquals(R.string.search_chip_colour to null, colourChipText(NO_FILTERS))
    }

    @Test
    fun oneColourIsItsName() {
        val filters = NO_FILTERS.copy(label = ColourFlag.WORK, labelCount = 1u)
        assertEquals(R.string.colour_flag_work to null, colourChipText(filters))
    }

    @Test
    fun severalColoursShowTheCount() {
        val filters = NO_FILTERS.copy(label = ColourFlag.WORK, labelCount = 2u)
        assertEquals(R.string.search_chip_colours to 2, colourChipText(filters))
    }

    @Test
    fun theChosenColoursAreEveryLabelInOrder() {
        // #1126: the binding's default keeps positional callers compiling, with no colour.
        assertEquals(emptyList<ColourFlag>(), NO_FILTERS.labels)
        assertEquals(emptyList<ColourFlag>(), chosenColours(NO_FILTERS))
        val order = listOf(ColourFlag.LATER, ColourFlag.WORK)
        val two = NO_FILTERS.copy(label = ColourFlag.LATER, labelCount = 2u, labels = order)
        assertEquals(order, chosenColours(two))
        // A caller that filled only the first colour still gets its dot.
        assertEquals(listOf(ColourFlag.WORK), chosenColours(NO_FILTERS.copy(label = ColourFlag.WORK, labelCount = 1u)))
        // But not when there are several: one dot would claim one colour.
        assertEquals(emptyList<ColourFlag>(), chosenColours(NO_FILTERS.copy(label = ColourFlag.WORK, labelCount = 2u)))
    }

    @Test
    fun theTextFollowsTheChosenColours() {
        val two = NO_FILTERS.copy(labels = listOf(ColourFlag.WORK, ColourFlag.LATER))
        assertEquals(R.string.search_chip_colours to 2, colourChipText(two))
        val one = NO_FILTERS.copy(labels = listOf(ColourFlag.LATER))
        assertEquals(R.string.colour_flag_later to null, colourChipText(one))
    }

    @Test
    fun aCountThatDisagreesWithTheListedColoursFollowsTheList() {
        // #1778 review: one colour listed is one dot, so the text names it, whatever the count says.
        val filters = NO_FILTERS.copy(label = ColourFlag.WORK, labelCount = 2u, labels = listOf(ColourFlag.WORK))
        assertEquals(R.string.colour_flag_work to null, colourChipText(filters))
    }

    @Test
    fun aCountPastIntsRangeIsStillSeveralColours() {
        // #1778 self-review: the core's count is a UInt; turned straight into an Int it went negative.
        val filters = NO_FILTERS.copy(label = ColourFlag.WORK, labelCount = UInt.MAX_VALUE)
        assertEquals(R.string.search_chip_colours to Int.MAX_VALUE, colourChipText(filters))
    }
}
