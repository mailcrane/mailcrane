package app.mailcrane.ui.search

import android.app.Application
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** #1339: an empty search says honestly what was searched, and offers the server search until it's done. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class SearchNoResultsTest {
    @get:Rule
    val compose = createComposeRule()

    private fun string(id: Int) = ApplicationProvider.getApplicationContext<Application>().getString(id)

    private fun show(
        state: SearchState,
        onSubmit: () -> Unit = {},
    ) {
        compose.setContent {
            MailcraneTheme {
                SearchContent(
                    state = state,
                    recent = emptyList(),
                    onQueryChange = {},
                    onSubmit = onSubmit,
                    onRecent = {},
                    onClearRecent = {},
                    onOpenMessage = {},
                    onBack = {},
                )
            }
        }
    }

    private val nothingFound = SearchState(query = "zebrafish", results = emptyList(), resultsQuery = "zebrafish")

    @Test
    fun beforeTheServerIsAskedItSaysOnlyDownloadedMailWasSearchedAndOffersTheServer() {
        var submitted = 0
        show(nothingFound, onSubmit = { submitted++ })
        compose.onNodeWithText(string(R.string.search_no_results_on_phone)).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_only_downloaded)).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.no_results_body)).assertDoesNotExist()
        compose.onNodeWithText(string(R.string.search_the_server)).performClick()
        compose.runOnIdle { assertEquals(1, submitted) }
    }

    @Test
    fun afterTheServerFoundNothingTooItSaysSoWithTheSpellingHint() {
        show(nothingFound.copy(serverSearched = true))
        compose.onNodeWithText(string(R.string.search_no_matches_anywhere)).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.no_results_body)).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_the_server)).assertDoesNotExist()
    }

    @Test
    fun fromTheUnifiedInboxItSaysToOpenOneAccountsFolderWithNoServerButton() {
        show(nothingFound.copy(canSearchServer = false))
        compose.onNodeWithText(string(R.string.search_no_results_on_phone)).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_only_downloaded_every_account)).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_the_server)).assertDoesNotExist()
        compose.onNodeWithText(string(R.string.no_results_body)).assertDoesNotExist()
    }

    @Test
    fun whileTheServerIsAskedNoEmptyStateShows() {
        show(nothingFound.copy(searchingServer = true))
        compose.onNodeWithText(string(R.string.search_no_results_on_phone)).assertDoesNotExist()
        compose.onNodeWithText(string(R.string.search_no_matches_anywhere)).assertDoesNotExist()
    }
}
