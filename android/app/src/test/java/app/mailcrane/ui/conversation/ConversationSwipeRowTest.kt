package app.mailcrane.ui.conversation

import app.mailcrane.settings.SwipeAction
import org.junit.Assert.assertEquals
import org.junit.Test

/** Which swipes take a message's row out of the conversation (#572 QA, case 2). */
class ConversationSwipeRowTest {
    @Test
    fun deleteAndArchiveTakeTheRowAwayTheOthersSpringBack() {
        val removes = SwipeAction.entries.filter(::conversationSwipeRemovesRow)
        // Archive hides the copy here at once; the archived copy only appears once its folder syncs, so a
        // row that sprang back would vanish a moment later.
        assertEquals(listOf(SwipeAction.ARCHIVE, SwipeAction.DELETE).sorted(), removes.sorted())
    }
}
