package app.mailcrane.widget

import app.mailcrane.R
import app.mailcrane.core.WidgetMessage
import app.mailcrane.core.WidgetSnapshot
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class InboxWidgetTest {
    private val snapshot =
        WidgetSnapshot(
            3u,
            listOf(WidgetMessage(1, 2, 2u, "Ana", "Lunch", 100, false)),
        )

    @Test
    fun contentIsShownNormally() {
        val c = widgetContent(snapshot, hideContent = false)
        assertEquals(3L, c.unread)
        assertEquals(listOf("Lunch"), c.messages.map { it.subject })
    }

    @Test
    fun hidingContentKeepsOnlyTheCount() {
        val c = widgetContent(snapshot, hideContent = true)
        assertEquals(3L, c.unread)
        assertTrue("no senders or subjects", c.messages.isEmpty())
    }

    /** #3219 review: a placeholder (#3214) says it couldn't be read, not "No subject". */
    @Test
    fun aPlaceholderSaysItCouldNotBeRead() {
        val string = { id: Int ->
            when (id) {
                R.string.message_no_subject -> "none"
                R.string.message_unreadable_subject -> "unreadable"
                else -> "?"
            }
        }
        val lunch = WidgetMessage(1, 2, 2u, "Ana", "Lunch", 100, false)
        assertEquals("Lunch", widgetSubject(lunch, string))
        assertEquals("none", widgetSubject(lunch.copy(subject = ""), string))
        assertEquals("unreadable", widgetSubject(lunch.copy(fromName = "", subject = "", unreadable = true), string))
    }
}
