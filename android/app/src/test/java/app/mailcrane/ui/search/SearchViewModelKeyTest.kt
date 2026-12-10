package app.mailcrane.ui.search

import app.mailcrane.core.UNIFIED_FOLDER_ID
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Test

/**
 * #1390: the search view model fixes its folder, and so whether it searches every account, when it's made. Keyed
 * by the account only, search opened from All inboxes after one account's Inbox reused the one-account model, and
 * the other accounts' results were missing.
 */
class SearchViewModelKeyTest {
    @Test
    fun allInboxesAndOneAccountsInboxHaveTheirOwnSearch() =
        assertNotEquals(searchViewModelKey(3, 10), searchViewModelKey(3, UNIFIED_FOLDER_ID))

    @Test
    fun anotherFolderOfTheSameAccountHasItsOwnSearch() =
        // The server search asks the folder it was made for (#1339), so another folder needs its own model too.
        assertNotEquals(searchViewModelKey(3, 10), searchViewModelKey(3, 11))

    @Test
    fun theSameFolderKeepsItsSearch() =
        // Back from a result to the same search keeps it, as before (#481 review).
        assertEquals(searchViewModelKey(3, 10), searchViewModelKey(3, 10))

    @Test
    fun anotherAccountHasItsOwnSearch() = assertNotEquals(searchViewModelKey(3, 10), searchViewModelKey(4, 10))
}
