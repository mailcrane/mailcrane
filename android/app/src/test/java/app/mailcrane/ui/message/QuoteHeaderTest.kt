package app.mailcrane.ui.message

import android.app.Application
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.core.MessageAddress
import app.mailcrane.core.MessageBody
import app.mailcrane.core.MessageDetail
import app.mailcrane.core.Priority
import app.mailcrane.core.ReplyKind
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en")
class QuoteHeaderTest {
    private val resources = ApplicationProvider.getApplicationContext<Application>().resources

    /** A message from [from] with a date past year 9999, so the line is the date-less form. */
    private fun from(from: MessageAddress) =
        MessageDetail(
            priority = Priority.NORMAL,
            id = 1,
            folderId = 1,
            from = from,
            to = emptyList(),
            cc = emptyList(),
            date = Long.MAX_VALUE,
            subject = "Hi",
            isSeen = true,
            isFlagged = false,
            body = MessageBody.Plain("Hi"),
            attachments = emptyList(),
        )

    private fun header(from: MessageAddress) = quoteHeader(resources, from(from), ReplyKind.REPLY)

    /**
     * #2672 self-review: the reader shows no address for one that claims another organisation by itself, so a reply
     * to it quotes "Unknown sender", never an empty sender; a name, or the address the reader shows, still leads.
     */
    @Test
    fun aSenderTheReaderShowsNoAddressForIsUnknown() {
        assertEquals("Unknown sender wrote:", header(MessageAddress("", "")))
        assertEquals("attacker.example wrote:", header(MessageAddress("", "attacker.example")))
        assertEquals("Ana wrote:", header(MessageAddress("Ana", "ana@example.org")))
        assertEquals("ana@example.org wrote:", header(MessageAddress("", "ana@example.org")))
    }
}
