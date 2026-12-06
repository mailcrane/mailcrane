package app.mailcrane.ui.search

import android.app.Application
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.core.DraftSearchResult
import app.mailcrane.core.DraftSummary
import app.mailcrane.core.NO_FILTERS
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
        onSearchServer: () -> Unit = {},
    ) {
        compose.setContent {
            MailcraneTheme {
                SearchContent(
                    state = state,
                    recent = emptyList(),
                    onQueryChange = {},
                    onSubmit = onSubmit,
                    onSearchServer = onSearchServer,
                    onRecent = {},
                    onClearRecent = {},
                    onOpenMessage = {},
                    onOpenDraft = {},
                    onBack = {},
                )
            }
        }
    }

    private val nothingFound =
        SearchState(query = "zebrafish", results = emptyList(), resultsQuery = "zebrafish", canSearchServer = true)

    @Test
    fun beforeTheServerIsAskedItSaysOnlyDownloadedMailWasSearchedAndOffersTheServer() {
        var submitted = 0
        var serverSearches = 0
        show(nothingFound, onSubmit = { submitted++ }, onSearchServer = { serverSearches++ })
        compose.onNodeWithText(string(R.string.search_no_results_on_phone)).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_only_downloaded)).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.no_results_body)).assertDoesNotExist()
        compose.onNodeWithText(string(R.string.search_the_server)).performClick()
        // Search the server, not the search key: only it says when the server couldn't be searched (#1339 review).
        compose.runOnIdle {
            assertEquals(1, serverSearches)
            assertEquals(0, submitted)
        }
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
        show(nothingFound.copy(canSearchServer = false, everyAccount = true))
        compose.onNodeWithText(string(R.string.search_no_results_on_phone)).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_only_downloaded_every_account)).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_the_server)).assertDoesNotExist()
        compose.onNodeWithText(string(R.string.no_results_body)).assertDoesNotExist()
    }

    @Test
    fun aJmapFolderOffersNoServerButtonThatCouldNeverWork() {
        // #1339 review: only an IMAP account has a server search to ask.
        show(nothingFound.copy(canSearchServer = false))
        compose.onNodeWithText(string(R.string.search_no_results_on_phone)).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_only_downloaded)).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_the_server)).assertDoesNotExist()
        compose.onNodeWithText(string(R.string.search_only_downloaded_every_account)).assertDoesNotExist()
    }

    private val onlyADraft =
        nothingFound.copy(
            drafts =
                listOf(
                    DraftSearchResult(
                        DraftSummary(1, "bob@example.net", "Zebrafish", "", 0, false, false),
                        1,
                        "ana@example.org",
                    ),
                ),
        )

    @Test
    fun withOnlyDraftsFoundItStillSaysNoMessageMatchedAndOffersTheServer() {
        // #1300 self-review: a draft found must not hide that no message was, nor the server search.
        var serverSearches = 0
        show(onlyADraft, onSearchServer = { serverSearches++ })
        compose.onNodeWithText("Zebrafish").assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_no_messages_on_phone)).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_only_downloaded)).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_the_server)).performClick()
        compose.runOnIdle { assertEquals(1, serverSearches) }
    }

    @Test
    fun whenMessagesCouldNotBeReadADraftFoundDoesNotSayNoMessageMatched() {
        // #1740 review: the messages weren't read, so "no messages match" would be untrue (#792).
        show(onlyADraft.copy(failed = true))
        compose.onNodeWithText("Zebrafish").assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_failed)).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_no_messages_on_phone)).assertDoesNotExist()
        compose.onNodeWithText(string(R.string.search_only_downloaded)).assertDoesNotExist()
    }

    @Test
    fun aDraftWhoseAccountIsUnknownShowsNoBlankAccountLine() {
        // #1740 review: an account that isn't found gives "", not an empty line in the row.
        val unknown = onlyADraft.drafts.single().copy(accountEmail = "")
        show(onlyADraft.copy(everyAccount = true, drafts = listOf(unknown)))
        compose.onNodeWithText("Zebrafish").assertIsDisplayed()
        compose.onAllNodes(hasText(""), useUnmergedTree = true).assertCountEquals(0)
    }

    @Test
    fun withOnlyDraftsAndAnUnreadDateTheServerIsStillOffered() {
        show(
            onlyADraft.copy(
                query = "zebrafish before:soon",
                resultsQuery = "zebrafish before:soon",
                filters = NO_FILTERS.copy(unreadableDates = listOf("soon")),
            ),
        )
        compose.onNodeWithText("Zebrafish").assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_the_server)).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_no_messages_on_phone)).assertDoesNotExist()
    }

    @Test
    fun withOnlyDraftsAfterTheServerFoundNothingItSaysSoWithNoButton() {
        show(onlyADraft.copy(serverSearched = true))
        compose.onNodeWithText(string(R.string.search_no_messages_anywhere)).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_the_server)).assertDoesNotExist()
    }

    @Test
    fun whileTheServerIsAskedNoEmptyStateShows() {
        show(nothingFound.copy(searchingServer = true))
        compose.onNodeWithText(string(R.string.search_no_results_on_phone)).assertDoesNotExist()
        compose.onNodeWithText(string(R.string.search_no_matches_anywhere)).assertDoesNotExist()
    }
}
