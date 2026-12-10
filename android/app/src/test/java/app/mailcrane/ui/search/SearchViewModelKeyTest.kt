package app.mailcrane.ui.search

import app.mailcrane.core.UNIFIED_FOLDER_ID
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Test

/**
 * #1390: the search view model fixes, when it's made, whether it searches every account. Keyed by the account
 * only, search opened from All inboxes after one account's Inbox reused the one-account model, and the other
 * accounts' results were missing.
 */
class SearchViewModelKeyTest {
    @Test
    fun allInboxesAndOneAccountsInboxHaveTheirOwnSearch() =
        assertNotEquals(searchViewModelKey(3, 10), searchViewModelKey(3, UNIFIED_FOLDER_ID))

    @Test
    fun allInboxesHasOneSearchWhicheverAccountWasLast() =
        assertEquals(searchViewModelKey(3, UNIFIED_FOLDER_ID), searchViewModelKey(4, UNIFIED_FOLDER_ID))

    @Test
    fun anotherFolderOfTheSameAccountKeepsItsSearch() =
        // The model follows the folder (SearchViewModel.showFolder), so a folder switch in two panes keeps the
        // query, and models don't pile up one per folder visited.
        assertEquals(searchViewModelKey(3, 10), searchViewModelKey(3, 11))

    @Test
    fun anotherAccountHasItsOwnSearch() = assertNotEquals(searchViewModelKey(3, 10), searchViewModelKey(4, 10))
}
