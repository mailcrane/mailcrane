package app.mailcrane.ui.search

import android.app.Application
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.NO_FILTERS
import app.mailcrane.core.Priority
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** #1406: a date the core couldn't read is said, in place of "No results" or above the results. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class SearchDateNoteTest {
    @get:Rule
    val compose = createComposeRule()

    private val context get() = ApplicationProvider.getApplicationContext<Application>()

    // The date between U+2068 and U+2069 (bidi isolates), as the note shows it.
    private fun note(date: String) = context.getString(R.string.search_date_not_understood, "\u2068$date\u2069")

    private fun show(
        state: SearchState,
        onSearchServer: () -> Unit = {},
    ) {
        compose.setContent {
            MailcraneTheme {
                SearchContent(
                    state = state,
                    recent = emptyList(),
                    onQueryChange = {},
                    onSubmit = {},
                    onSearchServer = onSearchServer,
                    onRecent = {},
                    onClearRecent = {},
                    onOpenMessage = {},
                    onBack = {},
                )
            }
        }
    }

    private fun searched(
        query: String,
        dates: List<String>,
        results: List<MessageSummary> = emptyList(),
    ) = SearchState(
        query = query,
        results = results,
        resultsQuery = query,
        filters = NO_FILTERS.copy(unreadableDates = dates),
        canSearchServer = true,
    )

    private val lunch =
        MessageSummary(
            priority = Priority.NORMAL,
            id = 1,
            fromName = "Ana",
            fromAddr = "ana@example.org",
            subject = "Lunch on Friday",
            snippet = "",
            date = 1_796_083_200,
            isSeen = true,
            isFlagged = false,
            hasAttachments = false,
        )

    @Test
    fun anUnreadableDateWithNothingFoundSaysSoInPlaceOfNoResults() {
        var serverSearches = 0
        show(searched("before:abc", listOf("abc")), onSearchServer = { serverSearches++ })
        compose.onNodeWithText(note("abc")).assertIsDisplayed()
        compose.onNodeWithText(context.getString(R.string.search_no_results_on_phone)).assertDoesNotExist()
        // Plain text, not a button, in a polite live region: TalkBack says it when it appears.
        compose
            .onNodeWithText(note("abc"))
            .assert(SemanticsMatcher.keyNotDefined(SemanticsProperties.Role))
        compose
            .onNode(SemanticsMatcher.expectValue(SemanticsProperties.LiveRegion, LiveRegionMode.Polite))
            .assertExists()
        // The rest of the query can still go to the server.
        compose.onNodeWithText(context.getString(R.string.search_the_server)).performClick()
        compose.runOnIdle { assertEquals(1, serverSearches) }
    }

    @Test
    fun afterTheServerWasAskedTheNoteStaysWithoutTheButton() {
        show(searched("before:abc", listOf("abc")).copy(serverSearched = true))
        compose.onNodeWithText(note("abc")).assertIsDisplayed()
        compose.onNodeWithText(context.getString(R.string.search_the_server)).assertDoesNotExist()
    }

    @Test
    @Config(qualifiers = "w411dp-h891dp")
    fun anUnreadableDateWithResultsShowsAboveThem() {
        show(searched("lunch after:abc", listOf("abc"), listOf(lunch)))
        val noteTop =
            compose
                .onNodeWithText(note("abc"))
                .assertIsDisplayed()
                .fetchSemanticsNode()
                .boundsInRoot.top
        // The results stay listed below the note. A row is one node that reads
        // as a whole (its own text is cleared), so it's found by what it says.
        val rowTop =
            compose
                .onNodeWithContentDescription("Lunch on Friday", substring = true)
                .assertIsDisplayed()
                .fetchSemanticsNode()
                .boundsInRoot.top
        assertTrue("note at $noteTop, row at $rowTop", noteTop < rowTop)
    }

    @Test
    fun aGoodDateShowsNoNote() {
        show(searched("before:2026-12-01", emptyList()))
        compose.onNodeWithText(context.getString(R.string.search_no_results_on_phone)).assertIsDisplayed()
    }

    @Test
    fun aQueryStillBeingTypedShowsNoNoteForTheOldResults() {
        // The results are for "before:2026-1", and the chips already read the newer text.
        show(searched("before:2026-1", listOf("2026-1x")).copy(query = "before:2026-1x"))
        compose.onNodeWithText(note("2026-1x")).assertDoesNotExist()
    }
}
