package app.mailcrane.ui.search

import android.app.Application
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.NO_FILTERS
import app.mailcrane.core.Priority
import app.mailcrane.ui.theme.MailcraneTheme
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

    private fun note(date: String) = context.getString(R.string.search_date_not_understood, date)

    private fun show(state: SearchState) {
        compose.setContent {
            MailcraneTheme {
                SearchContent(
                    state = state,
                    recent = emptyList(),
                    onQueryChange = {},
                    onSubmit = {},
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
        show(searched("before:abc", listOf("abc")))
        compose.onNodeWithText(note("abc")).assertIsDisplayed()
        compose.onNodeWithText(context.getString(R.string.search_no_results_on_phone)).assertDoesNotExist()
        compose.onNodeWithText(context.getString(R.string.search_the_server)).assertDoesNotExist()
        // Plain text, not a button: TalkBack reads it as it shows.
        compose
            .onNodeWithText(note("abc"))
            .assert(SemanticsMatcher.keyNotDefined(SemanticsProperties.Role))
    }

    @Test
    fun anUnreadableDateWithResultsShowsAboveThem() {
        show(searched("lunch after:abc", listOf("abc"), listOf(lunch)))
        val noteTop = compose.onNodeWithText(note("abc")).assertIsDisplayed().fetchSemanticsNode().boundsInRoot.top
        val rowTop = compose.onNodeWithText("Lunch on Friday").assertIsDisplayed().fetchSemanticsNode().boundsInRoot.top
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
