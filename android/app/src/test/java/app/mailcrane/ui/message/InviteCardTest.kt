package app.mailcrane.ui.message

import android.app.Application
import android.content.ContextWrapper
import android.content.Intent
import android.provider.CalendarContract
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.core.EventTime
import app.mailcrane.core.InviteAnswer
import app.mailcrane.core.InviteCard
import app.mailcrane.core.InviteMethod
import app.mailcrane.core.InvitePerson
import app.mailcrane.core.OrganiserSender
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowToast
import java.time.ZoneId
import java.util.Locale

@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class InviteCardTest {
    @get:Rule
    val compose = createComposeRule()

    private val newYork = ZoneId.of("America/New_York")
    private val words =
        InviteWhenWords(
            allDay = { "$it, all day" },
            range = { a, b -> "$a – $b" },
            original = { a, b -> "$a ($b)" },
            zoned = { a, b -> "$a $b" },
        )

    private fun card(
        method: InviteMethod = InviteMethod.REQUEST,
        start: EventTime? = EventTime.Utc(1_797_000_000),
        end: EventTime? = EventTime.Utc(1_797_003_600),
        cancelled: Boolean = false,
        isAttendee: Boolean = true,
        canReply: Boolean = true,
        myAnswer: InviteAnswer? = null,
        answerSent: Boolean = false,
        organiserSender: OrganiserSender? = null,
    ) = InviteCard(
        method = method,
        title = "Team sync",
        location = "Room 4",
        start = start,
        end = end,
        organizer = InvitePerson(name = "Ana Lima", email = "ana@example.org"),
        recurrence = null,
        changedOccurrence = false,
        cancelled = cancelled,
        isAttendee = isAttendee,
        canReply = canReply,
        myAnswer = myAnswer,
        answerSent = answerSent,
        organiserSender = organiserSender,
    )

    private fun show(
        card: InviteCard,
        waiting: Boolean = false,
        onAnswer: ((InviteAnswer, String) -> Unit)? = { _, _ -> },
    ) = compose.setContent { MailcraneTheme { InviteCardView(card, waiting, onAnswer) } }

    private fun shown(tag: String) =
        compose
            .onAllNodes(
                androidx.compose.ui.test
                    .hasTestTag(tag),
            ).fetchSemanticsNodes()
            .isNotEmpty()

    @Test
    fun anInvitationShowsItsEventAndSendsTheAnswerWithThePlainTitle() {
        val sent = mutableListOf<Pair<InviteAnswer, String>>()
        show(card()) { a, text -> sent += a to text }
        compose.onNodeWithText("Invitation").assertExists()
        compose.onNodeWithText("Team sync", substring = true).assertExists()
        compose.onNodeWithText("Room 4", substring = true).assertExists()
        compose.onNodeWithText("Ana Lima", substring = true).assertExists()
        assertTrue(shown(INVITE_ADD_TO_CALENDAR))
        compose.onNodeWithTag(inviteButtonTag(InviteAnswer.TENTATIVE)).performClick()
        // The reply's subject goes to the organiser: no display isolates in it.
        assertEquals(listOf(InviteAnswer.TENTATIVE to "Maybe: Team sync"), sent)
    }

    @Test
    fun anOrganiserFromAnotherOrganisationNamesTheSenderAndKeepsTheButtons() {
        val sent = mutableListOf<Pair<InviteAnswer, String>>()
        val invite = card(organiserSender = OrganiserSender.OtherOrganisation("mallory@example.com"))
        show(invite) { a, text -> sent += a to text }
        compose.onNodeWithTag(INVITE_ORGANISER_MISMATCH).assertExists()
        assertFalse(shown(INVITE_SENT_BY))
        compose.onNodeWithText("Sent by \u2066mallory@example.com\u2069, not by the organiser").assertExists()
        compose.onNodeWithText("Ana Lima", substring = true).assertExists()
        compose.onNodeWithTag(inviteButtonTag(InviteAnswer.ACCEPTED)).performClick()
        assertEquals(listOf(InviteAnswer.ACCEPTED to "Accepted: Team sync"), sent)
    }

    @Test
    fun aMismatchWithNoFromAddressNamesAnUnknownSender() {
        show(card(organiserSender = OrganiserSender.OtherOrganisation("")))
        compose.onNodeWithText("Sent by an unknown sender, not by the organiser").assertExists()
    }

    @Test
    fun aNeutralLineWithNoAddressNamesAnUnknownSender() {
        show(card(organiserSender = OrganiserSender.SameOrganisation("")))
        compose.onNodeWithText("Sent by an unknown sender").assertExists()
    }

    @Test
    fun theOrganisersOwnAddressHasNoLine() {
        show(card())
        assertFalse(shown(INVITE_ORGANISER_MISMATCH))
        assertFalse(shown(INVITE_SENT_BY))
    }

    @Test
    fun anotherAddressOfTheOrganisersOrganisationIsNamedWithoutAWarning() {
        val sent = mutableListOf<Pair<InviteAnswer, String>>()
        val invite = card(organiserSender = OrganiserSender.SameOrganisation("mallory@example.com"))
        show(invite) { a, text -> sent += a to text }
        compose.onNodeWithTag(INVITE_SENT_BY).assertExists()
        compose.onNodeWithText("Sent by \u2066mallory@example.com\u2069").assertExists()
        assertFalse(shown(INVITE_ORGANISER_MISMATCH))
        compose.onNodeWithTag(inviteButtonTag(InviteAnswer.ACCEPTED)).performClick()
        assertEquals(listOf(InviteAnswer.ACCEPTED to "Accepted: Team sync"), sent)
    }

    @Test
    fun aSenderTheInviteNamesAsSendingForTheOrganiserIsNamedWithoutAWarning() {
        val sent = mutableListOf<Pair<InviteAnswer, String>>()
        show(
            card(organiserSender = OrganiserSender.OnBehalf("assistant@corp.example")),
        ) { a, text -> sent += a to text }
        compose.onNodeWithTag(INVITE_SENT_BY).assertExists()
        compose
            .onNodeWithText("Sent by \u2066assistant@corp.example\u2069 for the organiser (the sender says so)")
            .assertExists()
        assertFalse(shown(INVITE_ORGANISER_MISMATCH))
        assertFalse(shown(INVITE_SENDER_CHECK_FAILED))
        compose.onNodeWithTag(inviteButtonTag(InviteAnswer.ACCEPTED)).performClick()
        assertEquals(listOf(InviteAnswer.ACCEPTED to "Accepted: Team sync"), sent)
    }

    @Test
    fun aSharedCalendarOrganiserIsNamedWithoutAWarning() {
        val sent = mutableListOf<Pair<InviteAnswer, String>>()
        show(card(organiserSender = OrganiserSender.SharedCalendar("colleague@company.example"))) { a, text ->
            sent +=
                a to text
        }
        compose.onNodeWithTag(INVITE_SENT_BY).assertExists()
        val line =
            "Sent by \u2066colleague@company.example\u2069; the organiser is a shared calendar (the sender says so)"
        compose.onNodeWithText(line).assertExists()
        assertFalse(shown(INVITE_ORGANISER_MISMATCH))
        assertFalse(shown(INVITE_SENDER_CHECK_FAILED))
        compose.onNodeWithTag(inviteButtonTag(InviteAnswer.DECLINED)).performClick()
        assertEquals(listOf(InviteAnswer.DECLINED to "Declined: Team sync"), sent)
    }

    @Test
    fun aFailedSenderCheckIsAWarningAndKeepsTheButtons() {
        val sent = mutableListOf<Pair<InviteAnswer, String>>()
        show(
            card(organiserSender = OrganiserSender.CheckFailed("ceo@company.example")),
        ) { a, text -> sent += a to text }
        compose.onNodeWithTag(INVITE_SENDER_CHECK_FAILED).assertExists()
        compose
            .onNodeWithText("Sent by \u2066ceo@company.example\u2069. The sender check failed for this address")
            .assertExists()
        assertFalse(shown(INVITE_SENT_BY))
        assertFalse(shown(INVITE_ORGANISER_MISMATCH))
        compose.onNodeWithTag(inviteButtonTag(InviteAnswer.ACCEPTED)).performClick()
        assertEquals(listOf(InviteAnswer.ACCEPTED to "Accepted: Team sync"), sent)
    }

    @Test
    fun theNewLinesWithNoAddressNameAnUnknownSender() {
        val lines =
            listOf(
                OrganiserSender.OnBehalf("") to "Sent by an unknown sender for the organiser (the sender says so)",
                OrganiserSender.SharedCalendar("") to
                    "Sent by an unknown sender; the organiser is a shared calendar (the sender says so)",
                OrganiserSender.CheckFailed(
                    "",
                ) to "Sent by an unknown sender. The sender check failed for this address",
            )
        compose.setContent {
            MailcraneTheme {
                androidx.compose.foundation.layout.Column {
                    lines.forEach { (sender, _) -> InviteCardView(card(organiserSender = sender), false) { _, _ -> } }
                }
            }
        }
        lines.forEach { (_, text) -> compose.onNodeWithText(text).assertExists() }
    }

    @Test
    fun theButtonsWaitWhileAnAnswerIsQueued() {
        show(card(), waiting = true)
        compose.onNodeWithTag(inviteButtonTag(InviteAnswer.ACCEPTED)).assertIsNotEnabled()
    }

    @Test
    fun aCancelledEventSaysSoAndOffersNothing() {
        show(card(method = InviteMethod.CANCEL, cancelled = true, canReply = false))
        compose.onNodeWithText("Cancelled event").assertExists()
        assertTrue(shown(INVITE_CANCELLED))
        InviteAnswer.entries.forEach { assertFalse(shown(inviteButtonTag(it))) }
        assertFalse(shown(INVITE_ADD_TO_CALENDAR))
    }

    @Test
    fun anInviteTheAccountIsntOnSaysSoWithoutButtons() {
        show(card(isAttendee = false, canReply = false))
        compose.onNodeWithText("You aren’t on this invite’s guest list").assertExists()
        InviteAnswer.entries.forEach { assertFalse(shown(inviteButtonTag(it))) }
    }

    @Test
    fun theCoresAnswerShowsInPlaceOfTheButtonsEvenWhereTheyWouldBeOffered() {
        // canReply left on: the answer the core has wins, so a stale flag can't bring the buttons back.
        show(card(myAnswer = InviteAnswer.ACCEPTED, answerSent = true))
        compose.onNodeWithTag(INVITE_ANSWER).assertExists()
        compose.onNodeWithText("You accepted").assertExists()
        InviteAnswer.entries.forEach { assertFalse(shown(inviteButtonTag(it))) }
    }

    @Test
    fun anAnswerStillInTheOutboxSaysSo() {
        show(card(canReply = false, myAnswer = InviteAnswer.DECLINED, answerSent = false))
        compose.onNodeWithText("You declined · Waiting in the Outbox").assertExists()
    }

    @Test
    fun aSentAnswerIsJustTheAnswer() {
        show(card(canReply = false, myAnswer = InviteAnswer.TENTATIVE, answerSent = true))
        compose.onNodeWithText("You said maybe").assertExists()
    }

    @Test
    fun aConversationsCardHasNoButtons() {
        show(card(), onAnswer = null)
        compose.onNodeWithText("Team sync", substring = true).assertExists()
        InviteAnswer.entries.forEach { assertFalse(shown(inviteButtonTag(it))) }
    }

    @Test
    fun aTimeInAnotherZoneAlsoShowsAsTheInviteGaveIt() {
        val text =
            inviteWhen(
                EventTime.Zoned("2026-12-10T15:00:00", "Europe/Berlin"),
                EventTime.Zoned("2026-12-10T16:00:00", "Europe/Berlin"),
                newYork,
                Locale.US,
                words,
            )!!
        // 15:00 in Berlin is 9:00 in New York that day; the end shows only its time, on the same day.
        assertTrue(text, text.startsWith("Dec 10, 2026, 9:00"))
        assertTrue(text, text.contains("– 10:00"))
        assertTrue(text, text.contains("(3:00"))
        assertTrue(text, text.contains("Central European"))
    }

    @Test
    fun aTimeInThePhonesOwnZoneShowsOnce() {
        val text =
            inviteWhen(
                EventTime.Zoned("2026-07-01T09:00:00", "America/Toronto"),
                null,
                newYork,
                Locale.US,
                words,
            )!!
        assertEquals(-1, text.indexOf('('))
        assertTrue(text, text.startsWith("Jul 1, 2026, 9:00"))
    }

    @Test
    fun anOffsetZoneUsesTheNameTheInviteGave() {
        val text =
            inviteWhen(
                EventTime.Offset("2026-12-10T15:00:00", 60, "W. Europe Standard Time"),
                null,
                newYork,
                Locale.US,
                words,
            )!!
        assertTrue(text, text.startsWith("Dec 10, 2026, 9:00"))
        assertTrue(text, text.contains("W. Europe Standard Time"))
    }

    @Test
    fun aZoneThePhoneDoesntKnowShowsTheTimeAsGivenWithItsName() {
        val text = inviteWhen(EventTime.Zoned("2026-12-10T15:00:00", "Mars/Base"), null, newYork, Locale.US, words)!!
        assertTrue(text, text.startsWith("Dec 10, 2026, 3:00"))
        assertTrue(text, text.contains("Mars/Base"))
    }

    @Test
    fun floatingAndUtcTimesHaveNoSecondZone() {
        val floating = inviteWhen(EventTime.Floating("2026-12-10T15:00:00"), null, newYork, Locale.US, words)!!
        assertTrue(floating, floating.startsWith("Dec 10, 2026, 3:00") && !floating.contains('('))
        // 2026-12-10 14:00 UTC is 9:00 in New York.
        val utc = inviteWhen(EventTime.Utc(1_796_911_200), null, newYork, Locale.US, words)!!
        assertTrue(utc, utc.startsWith("Dec 10, 2026, 9:00") && !utc.contains('('))
    }

    @Test
    fun aWholeDayEndsTheDayBeforeItsEnd() {
        assertEquals(
            "Dec 10, 2026, all day",
            inviteWhen(EventTime.AllDay("2026-12-10"), EventTime.AllDay("2026-12-11"), newYork, Locale.US, words),
        )
        assertEquals(
            "Dec 10, 2026 – Dec 12, 2026",
            inviteWhen(EventTime.AllDay("2026-12-10"), EventTime.AllDay("2026-12-13"), newYork, Locale.US, words),
        )
        assertNull(inviteWhen(null, null, newYork, Locale.US, words))
    }

    @Test
    fun addToCalendarHandsTheEventToTheCalendarApp() {
        val intent = addToCalendarIntent(card(), newYork)!!
        assertEquals(Intent.ACTION_INSERT, intent.action)
        assertEquals(CalendarContract.Events.CONTENT_URI, intent.data)
        assertEquals("Team sync", intent.getStringExtra(CalendarContract.Events.TITLE))
        assertEquals("Room 4", intent.getStringExtra(CalendarContract.Events.EVENT_LOCATION))
        assertEquals(1_797_000_000_000L, intent.getLongExtra(CalendarContract.EXTRA_EVENT_BEGIN_TIME, 0))
        assertEquals(1_797_003_600_000L, intent.getLongExtra(CalendarContract.EXTRA_EVENT_END_TIME, 0))

        val day = addToCalendarIntent(card(start = EventTime.AllDay("2026-12-10"), end = null), newYork)!!
        assertTrue(day.getBooleanExtra(CalendarContract.EXTRA_EVENT_ALL_DAY, false))
        // Midnight UTC, as Calendar keeps all-day events.
        assertEquals(1_796_860_800_000L, day.getLongExtra(CalendarContract.EXTRA_EVENT_BEGIN_TIME, 0))
        assertEquals(1_796_947_200_000L, day.getLongExtra(CalendarContract.EXTRA_EVENT_END_TIME, 0))

        assertNull(addToCalendarIntent(card(start = null), newYork))
    }

    @Test
    fun aWholeDayEndingOnItsStartStillLastsADay() {
        val day =
            addToCalendarIntent(
                card(start = EventTime.AllDay("2026-12-10"), end = EventTime.AllDay("2026-12-10")),
                newYork,
            )!!
        assertEquals(1_796_947_200_000L, day.getLongExtra(CalendarContract.EXTRA_EVENT_END_TIME, 0))
    }

    @Test
    fun aTimeInAZoneThePhoneDoesntKnowIsntGuessedIntoTheCalendar() {
        val unknown = card(start = EventTime.Zoned("2026-12-10T15:00:00", "Mars/Base"), end = null)
        assertNull(addToCalendarIntent(unknown, newYork))
        show(unknown)
        assertFalse(shown(INVITE_ADD_TO_CALENDAR))
        // A floating time is meant in the phone's own zone, so it can be added.
        val floating =
            addToCalendarIntent(
                card(start = EventTime.Floating("2026-12-10T15:00:00"), end = null),
                newYork,
            )!!
        assertEquals(
            java.time.LocalDateTime
                .parse("2026-12-10T15:00:00")
                .atZone(newYork)
                .toInstant()
                .toEpochMilli(),
            floating.getLongExtra(CalendarContract.EXTRA_EVENT_BEGIN_TIME, 0),
        )
    }

    /** #2039 review: after J/K the next message's view model is the one asked to read its card again. */
    @Test
    fun aChangeAfterMovingToAnotherMessageRereadsTheOneNowShown() {
        val replies = InviteReplies()
        val reads = mutableListOf<String>()
        var shown by mutableStateOf(1L to { reads += "first" })
        // Each message's own reread, as MessageScreen passes its view model's: the old one must not be kept.
        compose.setContent { RereadOnInviteChange(replies, shown.first, shown.second) }
        compose.runOnIdle { shown = 2L to { reads += "second" } }
        compose.runOnIdle { replies.queued(2) }
        compose.runOnIdle { assertEquals(listOf("second"), reads) }
        compose.runOnIdle { replies.queued(1) }
        compose.runOnIdle { assertEquals("a message no longer shown isn't read", listOf("second"), reads) }
    }

    /** #2039 self-review: an answer queued while no screen listened (a rotation) is read when the card comes back. */
    @Test
    fun anAnswerQueuedWhileNoScreenListenedIsReadWhenTheCardComesBack() {
        val replies = InviteReplies()
        replies.start(42)
        replies.queued(42)
        var reads = 0
        compose.setContent { RereadOnInviteChange(replies, 42) { reads++ } }
        compose.runOnIdle { assertEquals(1, reads) }
    }

    /** #3127: the sender writes the title and place, and a binder refusal of the intent mustn't crash the app. */
    @Test
    fun aRefusedCalendarIntentSaysSoInsteadOfCrashing() {
        val app = ApplicationProvider.getApplicationContext<Application>()
        var asked = 0
        val refusing =
            object : ContextWrapper(app) {
                override fun startActivity(intent: Intent?) {
                    asked++
                    throw RuntimeException("android.os.TransactionTooLargeException")
                }
            }
        addToCalendar(refusing, card(), newYork)
        assertEquals(1, asked)
        assertEquals("Couldn't add this event", ShadowToast.getTextOfLatestToast())
    }
}
