package app.mailcrane.ui.search

import android.app.Application
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.assertIsNotSelected
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.assertWidthIsEqualTo
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasAnyDescendant
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isNotSelected
import androidx.compose.ui.test.isPopup
import androidx.compose.ui.test.isSelected
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.ColourFlag
import app.mailcrane.core.NO_FILTERS
import app.mailcrane.core.SearchFilters
import app.mailcrane.ui.components.colourFlagName
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * #1126: the search Colour chip shows a dot for every chosen colour, and TalkBack names them all. #1780: its menu
 * (and the Account chip's) ticks the chosen items and marks them selected.
 */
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

    // #1780: the chip's menu marks the chosen colours with a check and the selected state, not by hue alone.

    private val anyColour get() = context.getString(R.string.search_chip_any_colour)

    /** The menu's item that reads [text] (the chip may show the same name, so only the popup's). */
    private fun item(text: String) = compose.onNode(hasText(text) and hasAnyAncestor(isPopup()))

    /** The check marks drawn inside the menu item that reads [text]. */
    private fun checksIn(text: String) =
        compose.onAllNodes(
            hasTestTag(MENU_CHECK) and hasAnyAncestor(hasClickAction() and hasAnyDescendant(hasText(text))),
            useUnmergedTree = true,
        )

    private fun openMenu() {
        chip.performClick()
        compose.waitForIdle()
    }

    /** Exactly [chosen] colours are ticked and selected; every other colour, and "Any colour", is neither. */
    private fun assertMarked(vararg chosen: ColourFlag) {
        for (flag in ColourFlag.entries) {
            val isChosen = flag in chosen
            item(name(flag)).assert(if (isChosen) isSelected() else isNotSelected())
            checksIn(name(flag)).assertCountEquals(if (isChosen) 1 else 0)
        }
    }

    @Test
    fun twoChosenColoursAreTickedAndSelectedInTheMenu() {
        show(chosen(ColourFlag.WORK, ColourFlag.LATER))
        openMenu()
        assertMarked(ColourFlag.WORK, ColourFlag.LATER)
        item(anyColour).assertIsNotSelected()
        checksIn(anyColour).assertCountEquals(0)
    }

    @Test
    fun oneChosenColourIsTheOnlyOneTicked() {
        show(chosen(ColourFlag.WORK))
        openMenu()
        assertMarked(ColourFlag.WORK)
        item(anyColour).assertIsNotSelected()
    }

    @Test
    fun allFiveChosenAreAllTicked() {
        show(chosen(*ColourFlag.entries.toTypedArray()))
        openMenu()
        assertMarked(*ColourFlag.entries.toTypedArray())
        item(anyColour).assertIsNotSelected()
    }

    @Test
    fun aRepeatedColourIsTickedOnce() {
        show(chosen(ColourFlag.WORK, ColourFlag.WORK))
        openMenu()
        assertMarked(ColourFlag.WORK)
    }

    @Test
    fun noColourMarksAnyColour() {
        show(NO_FILTERS)
        openMenu()
        assertMarked()
        item(anyColour).assertIsSelected()
        checksIn(anyColour).assertCountEquals(1)
    }

    @Test
    fun aCountWithoutTheColoursMarksNothing() {
        // The query has colours, but not which: no colour can be ticked, and "Any colour" would be wrong.
        show(NO_FILTERS.copy(label = ColourFlag.WORK, labelCount = 2u))
        openMenu()
        assertMarked()
        item(anyColour).assertIsNotSelected()
        checksIn(anyColour).assertCountEquals(0)
    }

    @Test
    fun atLargeTextTheTickedRowKeepsItsCheckAndTouchHeight() {
        compose.setContent {
            val density = LocalDensity.current
            CompositionLocalProvider(LocalDensity provides Density(density.density, fontScale = 2f)) {
                MailcraneTheme { SearchChips(chosen(ColourFlag.WORK), SearchChipActions()) }
            }
        }
        openMenu()
        item(name(ColourFlag.WORK)).assertIsSelected().assertHeightIsAtLeast(48.dp)
        checksIn(name(ColourFlag.WORK)).assertCountEquals(1)
    }

    @Test
    fun pickingAColourStillReplacesThemAndClosesTheMenu() {
        var picked: ColourFlag? = null
        compose.setContent {
            MailcraneTheme { SearchChips(chosen(ColourFlag.WORK), SearchChipActions(onLabel = { picked = it })) }
        }
        openMenu()
        item(name(ColourFlag.LATER)).performClick()
        compose.waitForIdle()
        assertEquals(ColourFlag.LATER, picked)
        compose.onNode(isPopup()).assertDoesNotExist()
    }

    @Test
    fun theChosenAccountIsTickedAndSelected() {
        val accounts = listOf(AccountSummary(1, "ana@example.org", "Ana"), AccountSummary(2, "bo@example.net", "Bo"))
        compose.setContent {
            MailcraneTheme {
                // The query's address may differ in case from the account's.
                SearchChips(NO_FILTERS.copy(account = "BO@example.net"), SearchChipActions(accounts = accounts))
            }
        }
        // The chip row scrolls sideways, and the Account chip is past the narrow test screen's edge.
        compose.onNodeWithTag("chip-account").performScrollTo().performClick()
        compose.waitForIdle()
        val all = context.getString(R.string.search_chip_all_accounts)
        item("bo@example.net").assertIsSelected()
        checksIn("bo@example.net").assertCountEquals(1)
        item("ana@example.org").assertIsNotSelected()
        checksIn("ana@example.org").assertCountEquals(0)
        item(all).assertIsNotSelected()
    }

    @Test
    fun theSearchedAccountIsTheOneTheStoreWouldMatch() {
        // The store keeps every account whose address or name contains `account:`, ignoring case (self-review).
        val ana = AccountSummary(1, "ana@example.org", "Ana Home")
        val hana = AccountSummary(2, "hana@example.org", "Hana")
        val bo = AccountSummary(3, "bo@example.net", "Bo Work")
        val accounts = listOf(ana, hana, bo)
        assertEquals(bo, searchedAccount(accounts, "bo work"))
        assertEquals(ana, searchedAccount(accounts, "ANA HOME"))
        // "ana@example.org" is in Hana's address too: both are searched, so neither is ticked.
        assertNull(searchedAccount(accounts, "ana@example.org"))
        assertNull(searchedAccount(accounts, "nobody"))
        // SQLite's `lower` folds ASCII only, so the store doesn't find "émile" for "ÉMILE": nor does the tick.
        val emile = AccountSummary(4, "e@example.com", "émile")
        assertEquals(emile, searchedAccount(accounts + emile, "éMILE"))
        assertNull(searchedAccount(accounts + emile, "ÉMILE"))
        assertNull(searchedAccount(accounts, null))
    }

    @Test
    fun noAccountIsTickedWhenTheServerSearchWouldMatchMoreThanTheStore() {
        // The store finds only "émile" for `account:émile`; the server, folding all of Unicode, finds "Émile Home"
        // too. A tick on B would hide A after "Search server" (review of #3144).
        val home = AccountSummary(1, "home@example.org", "Émile Home")
        val emile = AccountSummary(2, "e@example.com", "émile")
        assertNull(searchedAccount(listOf(home, emile), "émile"))
        // With only one account either way, it's ticked.
        assertEquals(emile, searchedAccount(listOf(emile), "émile"))
    }
}
