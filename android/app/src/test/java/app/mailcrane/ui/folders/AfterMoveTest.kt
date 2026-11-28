package app.mailcrane.ui.folders

import app.mailcrane.settings.AfterMoveAction
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** M4-15: which message shows after the open one is archived, deleted or moved. */
class AfterMoveTest {
    private val order = listOf(10L, 20L, 30L)
    private val of20 = neighboursIn(order, 20)

    @Test
    fun backToTheListIsTheDefaultAndNeverOpensAnything() {
        assertNull(messageAfterLeaving(of20, AfterMoveAction.LIST, order))
    }

    @Test
    fun nextAndPreviousAreTheNeighboursFromWhenItOpened() {
        assertEquals(Neighbours(previous = 10, next = 30), of20)
        // The list read from the store may still hold the message itself; its neighbours are what count.
        assertEquals(30L, messageAfterLeaving(of20, AfterMoveAction.NEXT, order))
        assertEquals(10L, messageAfterLeaving(of20, AfterMoveAction.PREVIOUS, order))
        // Or it no longer holds the message itself.
        assertEquals(30L, messageAfterLeaving(of20, AfterMoveAction.NEXT, listOf(10L, 30L)))
    }

    @Test
    fun mailArrivingAboveDoesNotShiftThem() {
        // #372 review: new mail at the top moved every index; the neighbours are ids.
        val refreshed = listOf(5L, 10L, 30L)
        assertEquals(30L, messageAfterLeaving(of20, AfterMoveAction.NEXT, refreshed))
        assertEquals(10L, messageAfterLeaving(of20, AfterMoveAction.PREVIOUS, refreshed))
    }

    @Test
    fun aNeighbourThatIsGoneToo_orTheEnds_goBackToTheList() {
        assertNull(messageAfterLeaving(of20, AfterMoveAction.NEXT, listOf(10L)))
        assertNull(messageAfterLeaving(neighboursIn(order, 30), AfterMoveAction.NEXT, order))
        assertNull(messageAfterLeaving(neighboursIn(order, 10), AfterMoveAction.PREVIOUS, order))
    }

    @Test
    fun aMessageOpenedFromElsewhereGoesBackToTheList() {
        // Opened from search (no neighbours), or not in the list at all.
        assertNull(neighboursIn(order, 99))
        assertNull(neighboursIn(order, null))
        assertNull(messageAfterLeaving(null, AfterMoveAction.NEXT, order))
        assertNull(messageAfterLeaving(null, AfterMoveAction.PREVIOUS, order))
    }

    @Test
    fun aNeighbourGoneFromTheListIsNotOpenedEvenWithNothingShown() {
        // #514: the current list comes from the store now; empty means it holds nothing, not "unknown".
        assertNull(messageAfterLeaving(of20, AfterMoveAction.NEXT, emptyList()))
    }

    @Test
    fun theOriginIsTheListItWasOpenedFrom() {
        // #514: from search there is none, so no neighbours; from a conversation it is that thread.
        val thread = listOf(5L, 20L, 6L)
        assertNull(
            originOf(20, OpenedFrom.SEARCH, folderId = 1, threadId = null, listOrder = order, threadOrder = thread),
        )
        assertNull(
            originOf(null, OpenedFrom.LIST, folderId = 1, threadId = null, listOrder = order, threadOrder = thread),
        )
        assertEquals(Origin(1, null, order), originOf(20, OpenedFrom.LIST, 1, null, order, thread))
        val fromThread = originOf(20, OpenedFrom.THREAD, 1, 9, order, thread)
        assertEquals(Origin(1, 9, thread), fromThread)
        assertEquals(Neighbours(previous = 5, next = 6), neighboursIn(fromThread!!.order, 20))
    }

    @Test
    fun jkBesideAConversationTakesTheFolderList() {
        // #580: side by side with a conversation open, J/K steps through the folder list, so a message reached
        // that way has the folder list as its origin, not the conversation still open beside it.
        val thread = listOf(5L, 20L, 6L)
        val origin = originOf(20, OpenedFrom.LIST, folderId = 1, threadId = 9, listOrder = order, threadOrder = thread)
        assertEquals(Origin(1, null, order), origin)
        assertEquals(Neighbours(previous = 10, next = 30), neighboursIn(origin!!.order, 20))
    }

    @Test
    fun reopeningTheSameMessageFromSearchDropsTheListsNeighbours() {
        // #580: the origin is re-taken for the same id when the source changes (MailboxScreen keys it on both).
        val fromList = originOf(20, OpenedFrom.LIST, 1, null, order, emptyList())
        val fromSearch = originOf(20, OpenedFrom.SEARCH, 1, null, order, emptyList())
        assertEquals(Neighbours(previous = 10, next = 30), neighboursIn(fromList!!.order, 20))
        assertNull(fromSearch?.let { neighboursIn(it.order, 20) })
    }
}
