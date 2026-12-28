package app.mailcrane.ui.search

import android.app.Application
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** #2052: search says how many messages weren't searched by their text, under the results or in the empty state. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class SearchUnsearchedLineTest {
    @get:Rule
    val compose = createComposeRule()

    private val resources get() = ApplicationProvider.getApplicationContext<Application>().resources

    private fun string(id: Int) = resources.getString(id)

    private fun line(
        count: Int,
        indexing: Boolean = false,
    ) = resources.getQuantityString(
        if (indexing) R.plurals.search_unsearched_text_indexing else R.plurals.search_unsearched_text,
        count,
        count,
    )

    private fun dropped(count: Int) = resources.getQuantityString(R.plurals.search_dropped_text, count, count)

    private fun both(
        toCome: String,
        dropped: String,
    ) = resources.getString(R.string.search_unsearched_and_dropped, toCome, dropped)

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
                    onOpenDraft = {},
                    onBack = {},
                )
            }
        }
    }

    private val found =
        SearchState(
            query = "okapi",
            resultsQuery = "okapi",
            results =
                listOf(
                    MessageSummary(
                        1,
                        "Ana",
                        "ana@example.org",
                        "Okapi",
                        "",
                        1_000,
                        false,
                        false,
                        false,
                        priority = Priority.NORMAL,
                    ),
                ),
            canSearchServer = true,
            unsearched = 3,
        )

    private fun lineNode() = compose.onNodeWithTag("search-unsearched", useUnmergedTree = true)

    @Test
    fun underTheResultsItSaysTheServerSearchedOnlyTheNewerMessages() {
        // #2699: the server stopped at its cap; its matches are shown, and that older messages weren't searched is said.
        show(found.copy(unsearched = 0, serverSearched = true, serverIncomplete = true))
        lineNode().assertIsDisplayed()
        compose
            .onNodeWithText(
                string(R.string.search_server_older_unsearched),
                useUnmergedTree = true,
            ).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_the_server)).assertDoesNotExist()
    }

    @Test
    fun aWholeServerAnswerSaysNothingOfOlderMessages() {
        show(found.copy(unsearched = 0, serverSearched = true))
        compose.onNodeWithText(string(R.string.search_server_older_unsearched)).assertDoesNotExist()
    }

    @Test
    fun underTheResultsItSaysHowManyWereNotSearchedAndOffersTheServer() {
        var serverSearches = 0
        show(found, onSearchServer = { serverSearches++ })
        lineNode().assertExists()
        compose.onNodeWithText(line(3)).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_the_server)).performClick()
        compose.runOnIdle { assertEquals(1, serverSearches) }
    }

    @Test
    fun textDroppedForTheBudgetIsSaidApartFromTextStillToCome() {
        // #2890: 3 messages searched without their text, 1 of them dropped for the budget: 2 still to come, 1 not
        // kept, each counted once, and "Getting their text now." only for the 2.
        show(found.copy(dropped = 1, indexing = true))
        compose.onNodeWithText(both(line(2, indexing = true), dropped(1))).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_the_server)).assertIsDisplayed()
    }

    @Test
    fun onlyDroppedTextSaysNothingOfGettingIt() {
        show(found.copy(dropped = 3, indexing = true))
        compose.onNodeWithText(dropped(3)).assertIsDisplayed()
        compose.onNodeWithText(line(3, indexing = true)).assertDoesNotExist()
    }

    /** #3126 review: the budget drops only the search text; a downloaded body still opens, so the line says "searched". */
    @Test
    fun theDroppedLineSaysTheTextIsNotSearchedNotThatItIsGone() {
        assertEquals("Text of 1 older message isn't searched on this phone, to save space.", dropped(1))
        assertEquals("Text of 3 older messages isn't searched on this phone, to save space.", dropped(3))
    }

    @Test
    fun withNothingFoundTheEmptyStateSaysTheDroppedPartToo() {
        show(found.copy(results = emptyList(), dropped = 1))
        compose.onNodeWithText(both(line(2), dropped(1)), substring = true).assertIsDisplayed()
    }

    /** [n] results, newest first. */
    private fun manyResults(n: Int) =
        (1..n.toLong()).map { found.results!!.first().copy(id = it, subject = "Okapi $it", date = 1_000_000 - it) }

    @Test
    fun whileMorePagesFollowTheOfferIsAboveTheResults() {
        // #2135 review: nearing the end reads the next page, so an offer under the results stayed out of reach
        // until every page was read.
        var serverSearches = 0
        show(found.copy(results = manyResults(200), moreResults = true), onSearchServer = { serverSearches++ })
        compose.onNodeWithText(line(3)).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_the_server)).assertIsDisplayed().performClick()
        compose.runOnIdle { assertEquals(1, serverSearches) }
        compose.onNodeWithText("Okapi 1", useUnmergedTree = true).assertIsDisplayed()
        compose.onNodeWithText("Okapi 200", useUnmergedTree = true).assertDoesNotExist()
    }

    @Test
    fun onceEveryPageIsReadTheOfferIsUnderTheResults() {
        show(found.copy(results = manyResults(200)))
        compose.onNodeWithText(line(3)).assertDoesNotExist()
        compose.onNodeWithText("Okapi 1", useUnmergedTree = true).assertIsDisplayed()
    }

    @Test
    fun withNothingUnsearchedThereIsNoLineButTheServerIsStillOffered() {
        // The search key doesn't ask the server when this phone found messages, so the button is the only way
        // to find older mail by sender or subject (#2052 self-review).
        var serverSearches = 0
        show(found.copy(unsearched = 0), onSearchServer = { serverSearches++ })
        compose.onNodeWithText(line(3)).assertDoesNotExist()
        compose.onNodeWithText(string(R.string.search_the_server)).performClick()
        compose.runOnIdle { assertEquals(1, serverSearches) }
    }

    @Test
    fun withNothingUnsearchedAndNoServerToAskThereIsNothingUnderTheResults() {
        show(found.copy(unsearched = 0, canSearchServer = false))
        lineNode().assertDoesNotExist()
        compose.onNodeWithText(string(R.string.search_the_server)).assertDoesNotExist()
    }

    @Test
    fun whileTheBackgroundDownloadRunsItSaysItIsGettingTheirText() {
        show(found.copy(unsearched = 1, indexing = true))
        compose.onNodeWithText(line(1, indexing = true)).assertIsDisplayed()
    }

    @Test
    fun aJmapAccountMentionsNoServer() {
        show(found.copy(canSearchServer = false))
        compose.onNodeWithText(line(3)).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_the_server)).assertDoesNotExist()
    }

    @Test
    fun fromAllInboxesItSaysToOpenOneAccountsFolder() {
        show(found.copy(canSearchServer = false, everyAccount = true))
        compose
            .onNodeWithText(resources.getString(R.string.search_unsearched_every_account, line(3)))
            .assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_the_server)).assertDoesNotExist()
    }

    @Test
    fun afterTheServerWasAskedTheLineStaysWithoutTheButton() {
        show(found.copy(serverSearched = true))
        compose.onNodeWithText(line(3)).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_the_server)).assertDoesNotExist()
    }

    @Test
    fun withNothingFoundTheCountReplacesOnlyDownloaded() {
        show(found.copy(results = emptyList()))
        compose.onNodeWithText(string(R.string.search_no_results_on_phone)).assertIsDisplayed()
        compose.onNodeWithText(line(3)).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_only_downloaded)).assertDoesNotExist()
        compose.onNodeWithText(string(R.string.search_the_server)).assertIsDisplayed()
    }

    @Test
    fun aFailedSearchOnThisPhoneStillOffersTheServer() {
        // #2052 review: the search key doesn't ask the server on a network the setting doesn't allow, so the button
        // stays under the failure; not once the server was asked.
        var serverSearches = 0
        val failed = found.copy(results = null, resultsQuery = "", unsearched = 0, failed = true)
        show(failed, onSearchServer = { serverSearches++ })
        compose.onNodeWithText(string(R.string.search_failed)).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_the_server)).performClick()
        compose.runOnIdle { assertEquals(1, serverSearches) }
    }

    @Test
    fun aFailedSearchOnThisPhoneOffersNoServerOnceAsked() {
        show(found.copy(results = null, resultsQuery = "", failed = true, serverSearched = true))
        compose.onNodeWithText(string(R.string.search_failed)).assertIsDisplayed()
        compose.onNodeWithText(string(R.string.search_the_server)).assertDoesNotExist()
    }

    @Test
    fun aCountForAnotherQueryIsNotShown() {
        // The query changed and its search hasn't answered yet: the count was for the last one.
        show(found.copy(query = "okapis"))
        compose.onNodeWithText(line(3)).assertDoesNotExist()
    }
}
