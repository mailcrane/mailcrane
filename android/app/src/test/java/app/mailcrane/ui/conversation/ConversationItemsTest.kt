package app.mailcrane.ui.conversation

import app.mailcrane.ui.conversation.ConversationItem.Collapsed
import app.mailcrane.ui.conversation.ConversationItem.Expanded
import app.mailcrane.ui.conversation.ConversationItem.Fold
import org.junit.Assert.assertEquals
import org.junit.Test

/**
 * #1383: which messages open expanded, and how the collapsed ones fold. The expected lists are worked out by hand
 * from the spec's fold rule, not from the code.
 */
class ConversationItemsTest {
    /** Messages 1 to [count], read except [unread], in list order. */
    private fun thread(
        count: Int,
        vararg unread: Long,
    ) = (1L..count).map { threadMessage(it).copy(isSeen = it !in unread) }

    /** The items as letters: C3 collapsed message 3, E3 expanded, F2x4 a fold of 4 from message 2. */
    private fun layout(
        count: Int,
        vararg unread: Long,
        revealed: Set<Long> = emptySet(),
    ): List<String> {
        val messages = thread(count, *unread)
        return conversationItems(messages, initialExpanded(messages), revealed).map {
            when (it) {
                is Collapsed -> "C${it.message.id}"
                is Expanded -> "E${it.message.id}"
                is Fold -> "F${it.firstId}x${it.count}"
            }
        }
    }

    @Test
    fun oneMessageIsExpandedWithNoFold() = assertEquals(listOf("E1"), layout(1))

    @Test
    fun fourMessagesNeverFold() = assertEquals(listOf("C1", "C2", "C3", "E4"), layout(4))

    @Test
    fun fiveMessagesNeverFold() = assertEquals(listOf("C1", "C2", "C3", "C4", "E5"), layout(5))

    @Test
    fun sixMessagesFoldTheFourBetween() = assertEquals(listOf("C1", "F2x4", "E6"), layout(6))

    @Test
    fun twentyFourReadMessagesShowTheFirstOneFoldAndTheNewest() = assertEquals(listOf("C1", "F2x22", "E24"), layout(24))

    @Test
    fun twentyFourMessagesWithTwoUnreadFoldBetweenThem() =
        assertEquals(
            listOf("C1", "F2x8", "E10", "F11x6", "E17", "F18x6", "E24"),
            layout(24, 10, 17),
        )

    @Test
    fun twentyFourUnreadMessagesAreAllExpanded() =
        assertEquals((1..24).map { "E$it" }, layout(24, *(1L..24L).toList().toLongArray()))

    @Test
    fun aRevealedFoldShowsItsMessagesAsRowsAndTheOthersStayFolded() =
        assertEquals(
            listOf("C1", "F2x8", "E10") + (11..16).map { "C$it" } + listOf("E17", "F18x6", "E24"),
            layout(24, 10, 17, revealed = setOf(11L)),
        )

    @Test
    fun theNewestIsTheLastInListOrderNotTheLatestDate() {
        // A sender writes its own Date: a forged future one makes no difference to which message is newest.
        val messages = listOf(threadMessage(1).copy(date = 9_999_999_999), threadMessage(2))
        assertEquals(setOf(2L), initialExpanded(messages))
    }

    @Test
    fun aRunCutShortByAnExpandedMessageFoldsOnlyFromFour() {
        val messages = thread(9)
        // 2-4 is a run of 3 (rows), 6-8 a run of 3 (rows): nothing folds.
        assertEquals(
            listOf("C1", "C2", "C3", "C4", "E5", "C6", "C7", "C8", "E9"),
            conversationItems(messages, setOf(5L, 9L), emptySet()).map {
                when (it) {
                    is Collapsed -> "C${it.message.id}"
                    is Expanded -> "E${it.message.id}"
                    is Fold -> "F${it.firstId}x${it.count}"
                }
            },
        )
    }

    /** #1383 self-review: rows the user opened never fold again when a message among them is expanded. */
    @Test
    fun anOpenedFoldStaysOpenWhenAMessageInItIsExpanded() {
        val messages = thread(10)
        val opened = (2L..9L).toSet()
        assertEquals(
            listOf("C1", "C2", "C3", "C4", "E5", "C6", "C7", "C8", "C9", "E10"),
            names(conversationItems(messages, setOf(5L, 10L), opened)),
        )
    }

    /** #1383 self-review: a message the user just collapsed (so revealed) keeps its row; its run doesn't fold. */
    @Test
    fun aRunHoldingACollapsedMessageDoesNotFold() {
        val messages = thread(9)
        assertEquals(
            (1..8).map { "C$it" } + "E9",
            names(conversationItems(messages, setOf(9L), revealedFolds = setOf(5L))),
        )
    }

    private fun names(items: List<ConversationItem>) =
        items.map {
            when (it) {
                is Collapsed -> "C${it.message.id}"
                is Expanded -> "E${it.message.id}"
                is Fold -> "F${it.firstId}x${it.count}"
            }
        }

    @Test
    fun keysAreUniqueAcrossMessagesAndFolds() {
        val messages = thread(24, 10, 17)
        val keys = conversationItems(messages, initialExpanded(messages), emptySet()).map { it.key }
        assertEquals(keys.size, keys.toSet().size)
    }
}
