package app.mailcrane.ui.text

import android.app.Application
import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.style.ResolvedTextDirection
import androidx.compose.ui.unit.LayoutDirection
import app.mailcrane.contacts.RecipientSuggestion
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.NO_FILTERS
import app.mailcrane.settings.AccountRows
import app.mailcrane.settings.groups.AccountNotificationRows
import app.mailcrane.ui.compose.FromPicker
import app.mailcrane.ui.compose.RecipientChip
import app.mailcrane.ui.compose.RecipientField
import app.mailcrane.ui.compose.RecipientFieldState
import app.mailcrane.ui.compose.RecipientSuggestions
import app.mailcrane.ui.compose.fromChoicesOf
import app.mailcrane.ui.folders.FolderDrawer
import app.mailcrane.ui.folders.ShownAddressLayout
import app.mailcrane.ui.search.SearchChipActions
import app.mailcrane.ui.search.SearchChips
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
 * #1449: an address takes its direction from its own text, so under an RTL layout `ana@example.org` is still laid
 * out left to right, and a Hebrew name right to left under either layout. The direction is the one Compose measured
 * (the platform's bidi algorithm), under an explicit layout direction.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class BidiDirectionTest {
    @get:Rule
    val compose = createComposeRule()

    private val ana = AccountSummary(1, "ana@example.org", "")
    private val sara = AccountSummary(2, "sara@example.org", "\u05E9\u05E8\u05D4")

    /** An address whose local part is Hebrew: laid out by its own text, it would read domain first. */
    private val rtlAddress = "\u05E9\u05E8\u05D4@example.org"
    private val hebrewLocal = AccountSummary(3, rtlAddress, "")

    @Test
    fun theDrawersAccountAddressIsLtrUnderAnRtlLayout() {
        show {
            FolderDrawer(folders = emptyList(), selectedFolderId = null, onSelect = {}, accounts = listOf(ana, sara))
        }
        assertDirection(ResolvedTextDirection.Ltr, shown("ana@example.org"))
    }

    @Test
    fun theSearchAccountChipAndMenuAreLtrUnderAnRtlLayout() {
        show {
            SearchChips(
                filters = NO_FILTERS.copy(account = "ana@example.org"),
                actions = SearchChipActions(accounts = listOf(ana, hebrewLocal)),
            )
        }
        assertDirection(ResolvedTextDirection.Ltr, shown("ana@example.org"))
        // The menu too: the Hebrew-local address is only in the menu.
        compose.onNodeWithTag("chip-account").performSemanticsAction(SemanticsActions.OnClick)
        assertDirection(ResolvedTextDirection.Ltr, shown(rtlAddress))
    }

    @Test
    fun aChosenAccountWithAHebrewLocalPartIsLtr() {
        show {
            SearchChips(
                filters = NO_FILTERS.copy(account = rtlAddress),
                actions = SearchChipActions(accounts = listOf(ana, hebrewLocal)),
            )
        }
        assertDirection(ResolvedTextDirection.Ltr, shown(rtlAddress))
    }

    @Test
    fun anAccountRowWithoutANameShowsItsAddressLtr() {
        show { Column { AccountRows(accounts = listOf(hebrewLocal), onOpen = {}) } }
        assertDirection(ResolvedTextDirection.Ltr, shown(rtlAddress))
    }

    @Test
    fun aSuggestionWithoutANameShowsItsAddressLtr() {
        show { RecipientSuggestions(listOf(RecipientSuggestion("", rtlAddress))) {} }
        assertDirection(ResolvedTextDirection.Ltr, shown(rtlAddress))
    }

    @Test
    fun eachFromFilterValueKeepsItsOwnDirection() {
        show(LayoutDirection.Ltr) {
            SearchChips(
                filters = NO_FILTERS.copy(from = listOf("\u05E9\u05E8\u05D4", "ana@example.org")),
                actions = SearchChipActions(accounts = emptyList()),
            )
        }
        val layout = layoutOf(compose.onNodeWithText("From:", substring = true, useUnmergedTree = true))
        val text = layout.layoutInput.text.text
        // In one shared isolate the Hebrew first value made it right to left, which put the second value first.
        val name = layout.getBoundingBox(text.indexOf("\u05E9")).left
        val address = layout.getBoundingBox(text.indexOf("ana")).left
        assertTrue(text, name < address)
    }

    @Test
    fun aComposeChipWithoutANameShowsItsAddressLtr() {
        val chip = RecipientChip(rtlAddress, "", rtlAddress, null)
        show {
            RecipientField(
                label = "To",
                state = RecipientFieldState(chips = listOf(chip)),
                onInput = {},
                onCommit = {},
                onRemove = {},
                onBackspaceWhenEmpty = {},
            )
        }
        assertDirection(ResolvedTextDirection.Ltr, shown(rtlAddress))
    }

    @Test
    fun theNotificationsAccountRowShowsAnAddressLtr() {
        show { Column { AccountNotificationRows(listOf(hebrewLocal)) } }
        assertDirection(ResolvedTextDirection.Ltr, shown(rtlAddress))
    }

    @Test
    fun theSettingsAccountRowIsLaidOutByItsOwnText() {
        show { Column { AccountRows(accounts = listOf(ana, sara), onOpen = {}) } }
        assertDirection(ResolvedTextDirection.Ltr, shown("ana@example.org"))
        assertDirection(ResolvedTextDirection.Ltr, shown("sara@example.org"))
        assertDirection(ResolvedTextDirection.Rtl, shown("\u05E9\u05E8\u05D4"))
    }

    @Test
    fun aHebrewNameIsRtlUnderAnLtrLayoutToo() {
        show(LayoutDirection.Ltr) { Column { AccountRows(accounts = listOf(sara), onOpen = {}) } }
        assertDirection(ResolvedTextDirection.Rtl, shown("\u05E9\u05E8\u05D4"))
        assertDirection(ResolvedTextDirection.Ltr, shown("sara@example.org"))
    }

    @Test
    fun recipientSuggestionsAreLtrUnderAnRtlLayout() {
        show {
            RecipientSuggestions(
                listOf(RecipientSuggestion("Ana Lima", "ana@example.org"), RecipientSuggestion("", "bo@example.org")),
            ) {}
        }
        assertDirection(ResolvedTextDirection.Ltr, shown("Ana Lima"))
        assertDirection(ResolvedTextDirection.Ltr, shown("ana@example.org"))
        assertDirection(ResolvedTextDirection.Ltr, shown("bo@example.org"))
    }

    @Test
    fun theComposeFromLineKeepsTheAddressLtrUnderAnRtlLayout() {
        val named = AccountSummary(1, "ana@example.org", "Ana Lima")
        val choices = fromChoicesOf(listOf(named), emptyMap(), null, null)
        show { FromPicker(choices = choices, selected = choices[0], enabled = true, onSelect = {}) }
        val field = fromField()
        val layout = layoutOf(field)
        val text = layout.layoutInput.text.text
        assertEquals("\u2068Ana Lima\u2069 \u2066<ana@example.org>\u2069", text)
        // Text inside isolates doesn't set the line's direction (UAX #9 P2), so the line follows the layout, and
        // the name and the address are each laid out in their own direction inside it.
        assertEquals(ResolvedTextDirection.Rtl, layout.getParagraphDirection(0))
        assertEquals(ResolvedTextDirection.Ltr, layout.getBidiRunDirection(text.indexOf("Lima")))
        assertEquals(ResolvedTextDirection.Ltr, layout.getBidiRunDirection(text.indexOf("example")))
    }

    @Test
    fun aBareFromAddressIsLtrUnderAnRtlLayout() {
        val choices = fromChoicesOf(listOf(ana), emptyMap(), null, null)
        show { FromPicker(choices = choices, selected = choices[0], enabled = true, onSelect = {}) }
        val layout = layoutOf(fromField())
        val text = layout.layoutInput.text.text
        assertEquals("\u2066ana@example.org\u2069", text)
        assertEquals(ResolvedTextDirection.Ltr, layout.getBidiRunDirection(text.indexOf("ana")))
        assertEquals(ResolvedTextDirection.Ltr, layout.getBidiRunDirection(text.indexOf("example")))
    }

    private fun show(
        direction: LayoutDirection = LayoutDirection.Rtl,
        content: @Composable () -> Unit,
    ) = compose.setContent {
        MailcraneTheme {
            CompositionLocalProvider(LocalLayoutDirection provides direction) { content() }
        }
    }

    /** The text node itself, not the row it is merged into: a list row's semantics hold its name and address. */
    private fun shown(text: String) = compose.onNodeWithText(text, useUnmergedTree = true)

    /** The From field: read-only, so it has no SetText action, only its editable text. */
    private fun fromField() = compose.onNode(SemanticsMatcher.keyIsDefined(SemanticsProperties.EditableText))

    private fun assertDirection(
        expected: ResolvedTextDirection,
        node: SemanticsNodeInteraction,
    ) {
        val layout = layoutOf(node)
        assertEquals(layout.layoutInput.text.text, expected, layout.getParagraphDirection(0))
    }

    private fun layoutOf(node: SemanticsNodeInteraction): TextLayoutResult {
        val config = node.fetchSemanticsNode().config
        // An account address in the drawer or the search menu is an AddressText, which gives its layout under its
        // own key (#1338).
        config.getOrNull(ShownAddressLayout)?.let { return it()!! }
        val results = mutableListOf<TextLayoutResult>()
        config[SemanticsActions.GetTextLayoutResult]
            .action!!
            .invoke(results)
        return results.single()
    }
}
