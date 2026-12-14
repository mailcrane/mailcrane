package app.mailcrane.ui.folders

import app.mailcrane.core.FolderRole
import app.mailcrane.core.FolderSummary
import app.mailcrane.settings.AfterMoveAction
import app.mailcrane.ui.compose.DraftRequest
import kotlinx.coroutines.runBlocking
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
    fun jAndKStepFromTheCopyShownAfterAFollowedMove() {
        // #1025: opened 20, the core followed it to its copy 99 in another folder of this list.
        val unified = listOf(10L, 20L, 99L, 30L)
        assertEquals(30L, messageAtStep(unified, shown = 99, opened = 20, delta = 1, neighbours = of20))
        // K steps past the stale original (still listed) instead of landing on it, already open (#1058 review).
        assertEquals(10L, messageAtStep(unified, shown = 99, opened = 20, delta = -1, neighbours = of20))
        // No follow: as before.
        assertEquals(30L, messageAtStep(order, shown = 20, opened = 20, delta = 1, neighbours = of20))
    }

    @Test
    fun withNeitherInTheListAnyMoreJAndKUseTheRememberedNeighbours() {
        // #1025: the copy is in Archive and the stale original went on a refresh; J/K used to jump to the top.
        val now = listOf(10L, 30L)
        assertEquals(30L, messageAtStep(now, shown = 99, opened = 20, delta = 1, neighbours = of20))
        assertEquals(10L, messageAtStep(now, shown = 99, opened = 20, delta = -1, neighbours = of20))
        // Opened from search (no neighbours): the first, as before.
        assertEquals(10L, messageAtStep(now, shown = 20, opened = 20, delta = 1, neighbours = null))
        // A remembered neighbour that left the list meanwhile never opens (#566, #1058 review): the first instead.
        assertEquals(10L, messageAtStep(listOf(10L), shown = 99, opened = 20, delta = 1, neighbours = of20))
    }

    @Test
    fun leavingDropsBothTheCopyActedOnAndTheOpenedRow() {
        // #1025, the unified-inbox hazard (#566): after deleting the copy 99, J/K must never reach it in Trash.
        val unified = listOf(10L, 20L, 99L, 30L)
        val left = withoutLeft(unified, opened = 20, acted = 99)
        assertEquals(listOf(10L, 30L), left)
        assertEquals(30L, messageAtStep(left, shown = 99, opened = 20, delta = 1, neighbours = of20))
        // No follow: only the message itself goes.
        assertEquals(listOf(10L, 30L), withoutLeft(order, opened = 20, acted = 20))
    }

    // #1317: J/K from a message opened in a conversation. Thread order 11..15 as the conversation shows it, a
    // folder list 1..5 that shares nothing with it; conversation 9 in folder 1.
    private val thread = listOf(11L, 12L, 13L, 14L, 15L)
    private val folder = listOf(1L, 2L, 3L, 4L, 5L)

    private fun inThread(
        open: Long,
        delta: Int,
        threadOrder: List<Long> = thread,
        shown: Long = open,
        openThreadId: Long? = 9,
        neighbours: Neighbours? = neighboursIn(thread, open),
    ): Step? =
        stepTarget(
            StepPosition(shown, open, OpenedFrom.THREAD, openThreadId, folderId = 1),
            origin = Origin(1, 9, thread),
            neighbours = neighbours,
            listOrder = folder,
            threadOrder = threadOrder,
            delta = delta,
        )

    @Test
    fun jAndKStepThroughTheConversationItWasOpenedFrom() {
        assertEquals(Step(13, OpenedFrom.THREAD), inThread(open = 12, delta = 1))
        assertEquals(Step(11, OpenedFrom.THREAD), inThread(open = 12, delta = -1))
    }

    @Test
    fun atEitherEndOfTheConversationNothingOpens() {
        assertNull(inThread(open = 15, delta = 1))
        assertNull(inThread(open = 11, delta = -1))
        // A one-message conversation: neither key opens anything.
        val one = listOf(11L)
        assertNull(inThread(open = 11, delta = 1, threadOrder = one, neighbours = neighboursIn(one, 11)))
        assertNull(inThread(open = 11, delta = -1, threadOrder = one, neighbours = neighboursIn(one, 11)))
    }

    @Test
    fun aStepInTheConversationKeepsItAsTheOrigin() {
        // The next J still steps in the conversation, and Back returns to it: the step counts as from the thread.
        val step = inThread(open = 12, delta = 1)!!
        assertEquals(OpenedFrom.THREAD, step.from)
        val origin =
            originOf(step.messageId, step.from, folderId = 1, threadId = 9, listOrder = folder, threadOrder = thread)
        assertEquals(Origin(1, 9, thread), origin)
        assertEquals(Step(14, OpenedFrom.THREAD), inThread(open = 13, delta = 1))
    }

    @Test
    fun aReplyArrivingWhileOpenIsReachedFromTheOldLast() {
        assertEquals(Step(16, OpenedFrom.THREAD), inThread(open = 15, delta = 1, threadOrder = thread + 16L))
    }

    @Test
    fun aMessageMovedOutOfTheConversationStepsToItsRememberedNeighbours() {
        // Archived from the reader and followed to its copy 99: neither is in the conversation any more.
        val now = listOf(11L, 13L, 14L, 15L)
        assertEquals(Step(13, OpenedFrom.THREAD), inThread(open = 12, shown = 99, delta = 1, threadOrder = now))
        assertEquals(Step(11, OpenedFrom.THREAD), inThread(open = 12, shown = 99, delta = -1, threadOrder = now))
        // With the remembered neighbour gone too, nothing opens: never the conversation's first, never a folder row.
        assertNull(inThread(open = 12, shown = 99, delta = 1, threadOrder = listOf(11L, 14L)))
        assertNull(inThread(open = 12, shown = 99, delta = 1, threadOrder = listOf(11L, 14L), neighbours = null))
    }

    @Test
    fun aConversationSpanningFoldersStepsThroughEveryCopyItShows() {
        // Inbox 11, Sent 50, Inbox 13: the Sent copy is a step like any other.
        val mixed = listOf(11L, 50L, 13L)
        assertEquals(
            Step(50, OpenedFrom.THREAD),
            inThread(open = 11, delta = 1, threadOrder = mixed, neighbours = neighboursIn(mixed, 11)),
        )
    }

    @Test
    fun withItsConversationClosedJAndKTakeTheFolderList() {
        // Side by side, the conversation closed and the message stayed open: the folder list, from its first.
        assertEquals(Step(1, OpenedFrom.LIST), inThread(open = 12, delta = 1, openThreadId = null))
        // Another conversation open now: not this one's order either.
        assertEquals(Step(1, OpenedFrom.LIST), inThread(open = 12, delta = 1, openThreadId = 8))
    }

    @Test
    fun fromTheFolderListJAndKAreUnchanged() {
        val origin = Origin(1, null, folder)
        val of3 = neighboursIn(folder, 3)
        val position = StepPosition(3, 3, OpenedFrom.LIST, openThreadId = 9, folderId = 1)
        assertEquals(Step(4, OpenedFrom.LIST), stepTarget(position, origin, of3, folder, thread, 1))
        assertEquals(Step(2, OpenedFrom.LIST), stepTarget(position, origin, of3, folder, thread, -1))
        assertNull(stepTarget(position.copy(shown = 5, opened = 5), origin, neighboursIn(folder, 5), folder, thread, 1))
        // Nothing open: the first, as before.
        val none = StepPosition(null, null, OpenedFrom.LIST, openThreadId = null, folderId = 1)
        assertEquals(Step(1, OpenedFrom.LIST), stepTarget(none, null, null, folder, thread, 1))
    }

    @Test
    fun fromSearchJAndKDoNothingUnlessTheListShowsTheHit() {
        // The folder's first message used to open, unrelated to the search.
        val position = StepPosition(12, 12, OpenedFrom.SEARCH, openThreadId = null, folderId = 1)
        assertNull(stepTarget(position, null, null, folder, thread, 1))
        assertNull(stepTarget(position, null, null, folder, thread, -1))
        // A hit the folder list shows (search closed, the message still open beside the list): from its row.
        val inList = StepPosition(3, 3, OpenedFrom.SEARCH, openThreadId = null, folderId = 1)
        assertEquals(Step(4, OpenedFrom.LIST), stepTarget(inList, null, null, folder, thread, 1))
        assertEquals(Step(2, OpenedFrom.LIST), stepTarget(inList, null, null, folder, thread, -1))
    }

    @Test
    fun fromASearchHitJAndKDoNothingWhileTheResultsAreShown() {
        // #2307: hit 3 is also in the folder list, but the results are on screen. J/K used to open the folder's 4 or
        // 2, which the results may not show, and the results pane then marked nothing.
        val hit = StepPosition(3, 3, OpenedFrom.SEARCH, openThreadId = null, folderId = 1, searchShown = true)
        assertNull(stepTarget(hit, null, null, folder, thread, 1))
        assertNull(stepTarget(hit, null, null, folder, thread, -1))
        // After a followed move too: the copy shown is in the list, and still nothing opens.
        assertNull(stepTarget(hit.copy(shown = 4), null, null, folder, thread, 1))
        // A hit the list doesn't show: nothing, as before.
        assertNull(stepTarget(hit.copy(shown = 12, opened = 12), null, null, folder, thread, 1))
        // Search closed since, the hit still open beside the list: from its row, as before.
        assertEquals(Step(4, OpenedFrom.LIST), stepTarget(hit.copy(searchShown = false), null, null, folder, thread, 1))
    }

    @Test
    fun withSearchOpenedOverAnOpenMessageJAndKDoNothing() {
        // #2307 self-review: side by side, a message opened from the folder list or a conversation stays open when
        // search opens over that list; the list they'd step through is no longer on screen.
        val fromList = StepPosition(3, 3, OpenedFrom.LIST, openThreadId = null, folderId = 1, searchShown = true)
        assertNull(stepTarget(fromList, Origin(1, null, folder), neighboursIn(folder, 3), folder, thread, 1))
        assertNull(stepTarget(fromList, Origin(1, null, folder), neighboursIn(folder, 3), folder, thread, -1))
        val fromThread = StepPosition(12, 12, OpenedFrom.THREAD, openThreadId = 9, folderId = 1, searchShown = true)
        assertNull(stepTarget(fromThread, Origin(1, 9, thread), neighboursIn(thread, 12), folder, thread, 1))
        // Search closed again: both step as before.
        assertEquals(
            Step(4, OpenedFrom.LIST),
            stepTarget(
                fromList.copy(searchShown = false),
                Origin(1, null, folder),
                neighboursIn(folder, 3),
                folder,
                thread,
                1,
            ),
        )
        assertEquals(
            Step(13, OpenedFrom.THREAD),
            stepTarget(
                fromThread.copy(searchShown = false),
                Origin(1, 9, thread),
                neighboursIn(thread, 12),
                folder,
                thread,
                1,
            ),
        )
    }

    @Test
    fun fromAConversationWithNoOriginYetJAndKStillStayInIt() {
        // No folder selected when it opened, so no origin: the open conversation still decides, never a folder row.
        val position = StepPosition(12, 12, OpenedFrom.THREAD, openThreadId = 9, folderId = null)
        assertEquals(Step(13, OpenedFrom.THREAD), stepTarget(position, null, null, folder, thread, 1))
        assertNull(stepTarget(position.copy(shown = 99, opened = 98), null, null, folder, thread, 1))
    }

    @Test
    fun aStepOntoAConversationsDraftOpensItInComposeAndJGoesOnPastIt() {
        // #1317 review: Inbox 11, the user's Drafts copy 12 of a reply, Inbox 13. J from 11 goes through the
        // lookup a tap goes through, so the draft opens in compose, not only read-only on the message screen.
        val step =
            inThread(
                open = 11,
                delta = 1,
                threadOrder = draftThread,
                neighbours = neighboursIn(draftThread, 11),
            )!!
        assertEquals(Step(12, OpenedFrom.THREAD), step)
        val (shown, edited) = landing(step)
        assertEquals(listOf(step), shown)
        assertEquals(listOf(DraftRequest(messageId = 12)), edited)
        // The draft is the open message now, so the next J reaches 13 instead of the draft again.
        val after =
            inThread(open = 12, delta = 1, threadOrder = draftThread, neighbours = neighboursIn(draftThread, 12))
        assertEquals(Step(13, OpenedFrom.THREAD), after)
        // A message that isn't a draft opens to read only.
        assertEquals(listOf(Step(13, OpenedFrom.THREAD)) to emptyList<DraftRequest>(), landing(after!!))
    }

    @Test
    fun aStepWhoseScreenChangedDuringTheLookupOpensNothing() {
        assertEquals(
            emptyList<Step>() to emptyList<DraftRequest>(),
            landing(Step(12, OpenedFrom.THREAD), applies = false),
        )
    }

    private val draftThread = listOf(11L, 12L, 13L)

    /** What a J/K step in [draftThread] shows and edits, looked up as a tap is (12 is the draft). */
    private fun landing(
        step: Step,
        applies: Boolean = true,
    ): Pair<List<Step>, List<DraftRequest>> {
        val inbox = FolderSummary(1, "INBOX", FolderRole.INBOX, 0u, 3u)
        val shown = mutableListOf<Step>()
        val edited = mutableListOf<DraftRequest>()
        runBlocking {
            openThreadStep(
                step,
                lookup = { id, from -> messageOpening(id, from, inbox) { if (it == 12L) 12L else null } },
                stillApplies = { applies },
                show = { shown += it },
                edit = { edited += it },
            )
        }
        return shown to edited
    }
}
