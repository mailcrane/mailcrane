package app.mailcrane.ui.folders

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** #1245 review: a tap whose draft lookup ends after the user went elsewhere is dropped. */
class TapPlaceTest {
    private val inSearch =
        TapPlace(accountId = 1, folderId = 2, search = 1, threadId = null, openMessage = null, covered = false)

    @Test
    fun aTapStillAppliesWhereItWasMade() {
        assertTrue(tapStillApplies(inSearch, inSearch.copy()))
    }

    @Test
    fun aTapIsDroppedAfterTheUserWentElsewhere() {
        for (now in listOf(
            inSearch.copy(accountId = 3),
            inSearch.copy(folderId = 4),
            inSearch.copy(search = null),
            inSearch.copy(search = 2),
            inSearch.copy(threadId = 5),
            inSearch.copy(openMessage = 6),
            inSearch.copy(covered = true),
        )) {
            assertFalse("$now", tapStillApplies(inSearch, now))
        }
    }

    @Test
    fun theOpenMessageClosingOnItsOwnDoesNotDropATap() {
        // Two panes: the message beside the list was moved by sync while the tap was looked up.
        val besideIt = inSearch.copy(search = null, openMessage = 7)
        assertTrue(tapStillApplies(besideIt, besideIt.copy(openMessage = null)))
        assertFalse("J/K to another", tapStillApplies(besideIt, besideIt.copy(openMessage = 8)))
    }
}
