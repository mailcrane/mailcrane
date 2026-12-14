package app.mailcrane.ui.messagelist

import android.app.Application
import android.provider.Settings
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onRoot
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.core.ThreadSummary
import app.mailcrane.ui.message.DrawnIconKey
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.time.LocalDateTime
import java.time.ZoneId
import java.time.ZonedDateTime
import java.util.Locale

@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class MessageRowTest {
    @get:Rule
    val compose = createComposeRule()

    // The row's time follows the device's 12/24-hour setting (#509): pin it, so the expected times
    // don't depend on the runner's locale.
    @Before
    fun use24HourClock() {
        Settings.System.putString(
            ApplicationProvider.getApplicationContext<Application>().contentResolver,
            Settings.System.TIME_12_24,
            "24",
        )
    }

    private val zone = ZoneId.of("Europe/London")
    private val now = ZonedDateTime.of(LocalDateTime.of(2026, 11, 24, 15, 0), zone)

    private fun at(
        day: Int,
        hour: Int,
        minute: Int,
    ) = ZonedDateTime.of(LocalDateTime.of(2026, 11, day, hour, minute), zone).toEpochSecond()

    private val lunch =
        MessageSummary(
            priority = Priority.NORMAL,
            id = 1,
            fromName = "Ana",
            fromAddr = "ana@example.org",
            subject = "Lunch",
            snippet = "Shall we meet at noon?",
            date = at(24, 10, 42),
            isSeen = false,
            isFlagged = false,
            hasAttachments = true,
        )

    private fun show(message: MessageSummary) {
        compose.setContent {
            MailcraneTheme { MessageRow(message = message, now = now, locale = Locale.UK) }
        }
    }

    @Test
    fun rowIsOneTalkBackItemWithEveryState() {
        show(lunch)
        compose
            .onNodeWithContentDescription("Unread. From Ana. Subject: Lunch. 10:42. Has attachment.")
            .assertExists()
        // The inner texts and icons are not separate items.
        compose
            .onAllNodes(SemanticsMatcher.keyIsDefined(SemanticsProperties.ContentDescription))
            .assertCountEquals(1)
        compose.onAllNodes(SemanticsMatcher.keyIsDefined(SemanticsProperties.Text)).assertCountEquals(0)
    }

    @Test
    fun readFlaggedRowWithoutSenderOrSubject() {
        show(
            lunch.copy(
                isSeen = true,
                isFlagged = true,
                hasAttachments = false,
                fromName = "",
                fromAddr = "",
                subject = "",
            ),
        )
        compose
            .onNodeWithContentDescription("Flagged. From Unknown sender. Subject: (No subject). 10:42.")
            .assertExists()
    }

    /** #1370: a flagged row's star is the filled one, as in the reader. */
    @Test
    fun aFlaggedRowDrawsTheFilledStar() {
        show(lunch.copy(isFlagged = true))
        val drawn =
            compose
                .onNode(
                    SemanticsMatcher.keyIsDefined(RowLinesKey),
                ).fetchSemanticsNode()
                .config
                .getOrNull(DrawnIconKey)
        assertEquals(R.drawable.ic_mc_star_filled, drawn)
    }

    /** An unflagged row draws no star at all. */
    @Test
    fun anUnflaggedRowDrawsNoStar() {
        show(lunch.copy(isFlagged = false))
        val drawn =
            compose
                .onNode(
                    SemanticsMatcher.keyIsDefined(RowLinesKey),
                ).fetchSemanticsNode()
                .config
                .getOrNull(DrawnIconKey)
        assertEquals(null, drawn)
    }

    @Test
    fun senderFallsBackToAddress() {
        show(lunch.copy(fromName = " "))
        compose.onRoot().assertExists()
        compose
            .onNodeWithContentDescription("Unread. From ana@example.org. Subject: Lunch. 10:42. Has attachment.")
            .assertExists()
    }

    // #2288: a From name of only invisible characters (ZWSP, a word joiner) is no name: the row names the address
    // rather than showing an empty sender.
    @Test
    fun anInvisibleSenderNameShowsTheAddress() {
        show(lunch.copy(fromName = "\u200B\u2060", fromAddr = "spy@example.net"))
        compose
            .onNodeWithContentDescription("Unread. From spy@example.net. Subject: Lunch. 10:42. Has attachment.")
            .assertExists()
    }

    // #2288: in a conversation's row, a participant whose name has nothing visible is left out, not an empty slot
    // between commas; with none left, the newest sender's address shows.
    @Test
    fun aThreadLeavesOutAnInvisibleParticipant() {
        val people = listOf("\u200B", "Bob", "\u2060\u2065")
        val thread = ThreadSummary(7, "Plans", people, 3u, 1u, 1_000, false, false, 70)
        assertEquals("Bob", threadAsSummary(thread, lunch).fromName)
        val hidden = thread.copy(participants = listOf("\u200B", "\u2060"))
        val row = threadAsSummary(hidden, lunch.copy(fromAddr = "spy@example.net"))
        assertEquals("", row.fromName)
        val resources = ApplicationProvider.getApplicationContext<Application>().resources
        assertEquals("spy@example.net", senderLabel(row, resources))
    }

    // #1466: the core empties a From name that claims another organisation's address
    // ("security@yourbank.example" <x@attacker.example>), so the row names the real address.
    @Test
    fun lookAlikeSenderShowsTheRealAddress() {
        show(lunch.copy(fromName = "", fromAddr = "x@attacker.example"))
        compose
            .onNodeWithContentDescription("Unread. From x@attacker.example. Subject: Lunch. 10:42. Has attachment.")
            .assertExists()
    }

    @Test
    fun hostileDateStillRenders() {
        show(lunch.copy(date = Long.MIN_VALUE))
        compose
            .onNodeWithContentDescription("Unread. From Ana. Subject: Lunch. Has attachment.")
            .assertExists()
    }

    @Test
    fun relativeDates() {
        val uk = Locale.UK
        assertEquals("10:42", formatListDate(at(24, 10, 42), now, uk))
        assertEquals("Wed", formatListDate(at(18, 9, 0), now, uk)) // six days ago
        assertEquals("17/11/2026", formatListDate(at(17, 9, 0), now, uk)) // a week ago
        assertEquals("25/11/2026", formatListDate(at(25, 9, 0), now, uk)) // clock skew: tomorrow
        assertEquals("", formatListDate(Long.MAX_VALUE, now, uk))
        assertEquals("Mi.", formatListDate(at(18, 9, 0), now, Locale.GERMANY))
    }
}
