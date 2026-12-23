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

    /**
     * A message from [from] with a date past year 9999, so the line is the date-less form. [quoteName] is the name the
     * rows show (the core's `shown_sender_name`), `""` for one it drops.
     */
    private fun from(
        from: MessageAddress,
        quoteName: String = "",
    ) = MessageDetail(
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
        quoteName = quoteName,
    )

    private fun header(
        from: MessageAddress,
        quoteName: String = "",
        kind: ReplyKind = ReplyKind.REPLY,
    ) = quoteHeader(resources, from(from, quoteName), kind)

    /**
     * #2672 self-review: the reader shows no address for one that claims another organisation by itself, so a reply
     * to it quotes "Unknown sender", never an empty sender; a name, or the address the reader shows, still leads.
     */
    @Test
    fun aSenderTheReaderShowsNoAddressForIsUnknown() {
        assertEquals("Unknown sender wrote:", header(MessageAddress("", "")))
        assertEquals("attacker.example wrote:", header(MessageAddress("", "attacker.example")))
        assertEquals("Ana wrote:", header(MessageAddress("Ana", "ana@example.org"), quoteName = "Ana"))
        assertEquals("ana@example.org wrote:", header(MessageAddress("", "ana@example.org")))
    }

    /**
     * #2717: the reader keeps a look-alike name for its banner, but the quote line takes the rows' name, `""` for it,
     * so a reply quotes the real address instead of the claim; reply-all the same. The forward intro is unchanged.
     */
    @Test
    fun aLookAlikeNameIsNotQuoted() {
        for (claim in listOf("security@yourbank.example", "YourBank.Example.", "\u202Emoc.elpmaxe@oec")) {
            val reader = MessageAddress(claim, "x@attacker.example")
            assertEquals("x@attacker.example wrote:", header(reader))
            assertEquals("x@attacker.example wrote:", header(reader, kind = ReplyKind.REPLY_ALL))
        }
        assertEquals(
            resources.getString(app.mailcrane.R.string.forward_header),
            header(MessageAddress("security@yourbank.example", "x@attacker.example"), kind = ReplyKind.FORWARD),
        )
    }
}
