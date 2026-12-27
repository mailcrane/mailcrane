package app.mailcrane.ui.message

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.provider.CalendarContract
import android.widget.Toast
import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.core.EventTime
import app.mailcrane.core.InviteAnswer
import app.mailcrane.core.InviteCard
import app.mailcrane.core.InviteMethod
import app.mailcrane.core.OrganiserSender
import app.mailcrane.ui.text.isolate
import app.mailcrane.ui.text.ltrIsolate
import app.mailcrane.ui.theme.outlinedButtonBorder
import java.time.Instant
import java.time.LocalDate
import java.time.LocalDateTime
import java.time.ZoneId
import java.time.ZoneOffset
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.time.format.TextStyle
import java.util.Locale

const val INVITE_CARD = "invite-card"
const val INVITE_CANCELLED = "invite-cancelled"
const val INVITE_ANSWER = "invite-answer"
const val INVITE_ADD_TO_CALENDAR = "invite-add-to-calendar"
const val INVITE_ORGANISER_MISMATCH = "invite-organiser-mismatch"
const val INVITE_SENT_BY = "invite-sent-by"
const val INVITE_SENDER_CHECK_FAILED = "invite-sender-check-failed"

/**
 * Answering from the full reader (#263): [waiting] holds the buttons while an answer is being queued and the card
 * not yet read again with it, and [onAnswer] sends one with the reply's text.
 */
class InviteAnswering(
    val waiting: Boolean,
    val onAnswer: (InviteAnswer, String) -> Unit,
)

/** The tag of the button that sends [answer]. */
fun inviteButtonTag(answer: InviteAnswer): String = "invite-${answer.name.lowercase()}"

/** One end of an event, placed on the timeline (#263). */
internal sealed interface EventPoint {
    /** A moment: shown in the phone's zone, and as the invite gave it when its zone ([zone], named [label]) differs. */
    data class At(
        val instant: Instant,
        val zone: ZoneId? = null,
        val label: String? = null,
    ) : EventPoint

    /** A clock time with no zone to place it (floating, or a zone the phone doesn't know, then named [label]). */
    data class Clock(
        val time: LocalDateTime,
        val label: String? = null,
    ) : EventPoint

    /** A whole day. */
    data class Day(
        val date: LocalDate,
    ) : EventPoint
}

/** Where [t] falls; null when its date can't be read (it was already checked by the core, so this is rare). */
internal fun eventPoint(t: EventTime): EventPoint? =
    runCatching {
        when (t) {
            is EventTime.Utc -> EventPoint.At(Instant.ofEpochSecond(t.epochSeconds))
            is EventTime.Zoned -> {
                val local = LocalDateTime.parse(t.local)
                val zone = runCatching { ZoneId.of(t.tzid) }.getOrNull()
                // A zone the phone's database doesn't know: the time as given, with its zone's name (FFI docs).
                if (zone == null) {
                    EventPoint.Clock(local, t.tzid)
                } else {
                    EventPoint.At(local.atZone(zone).toInstant(), zone, null)
                }
            }
            is EventTime.Offset -> {
                val offset = ZoneOffset.ofTotalSeconds(t.offsetMinutes * 60)
                EventPoint.At(LocalDateTime.parse(t.local).toInstant(offset), offset, t.label)
            }
            is EventTime.Floating -> EventPoint.Clock(LocalDateTime.parse(t.local))
            is EventTime.AllDay -> EventPoint.Day(LocalDate.parse(t.date))
        }
    }.getOrNull()

/** The words [inviteWhen] puts around its dates: the card's string resources, or a test's own. */
internal class InviteWhenWords(
    val allDay: (String) -> String,
    val range: (String, String) -> String,
    val original: (String, String) -> String,
    /** A time and its zone's name, "3:00 PM Central European Standard Time". */
    val zoned: (String, String) -> String,
)

/**
 * The event's time as one line, in the phone's zone [here]: "Dec 10, 2026, 9:00 AM – 10:00 AM". A time whose
 * zone has another offset than [here] then also gets the time as the invite gave it, with that zone's name, as in
 * "(3:00 PM Central European Standard Time)". A whole day's end is the day after its last (RFC 5545 §3.6.1), so a
 * one-day event shows one date. Null without a start.
 */
internal fun inviteWhen(
    start: EventTime?,
    end: EventTime?,
    here: ZoneId,
    locale: Locale,
    words: InviteWhenWords,
): String? {
    val from = start?.let(::eventPoint) ?: return null
    val to = end?.let(::eventPoint)
    val date = DateTimeFormatter.ofLocalizedDate(FormatStyle.MEDIUM).withLocale(locale)
    val dateTime = DateTimeFormatter.ofLocalizedDateTime(FormatStyle.MEDIUM, FormatStyle.SHORT).withLocale(locale)
    val time = DateTimeFormatter.ofLocalizedTime(FormatStyle.SHORT).withLocale(locale)
    if (from is EventPoint.Day) {
        val last = (to as? EventPoint.Day)?.date?.minusDays(1)?.takeIf { it.isAfter(from.date) }
        return if (last == null) {
            words.allDay(date.format(from.date))
        } else {
            words.range(date.format(from.date), date.format(last))
        }
    }
    val fromLocal = localTime(from, here) ?: return null
    val toLocal = to?.let { localTime(it, here) }
    val startText =
        if (toLocal == null) {
            dateTime.format(fromLocal)
        } else {
            // The end's date only when it's another day than the start's.
            val endText = if (toLocal.toLocalDate() == fromLocal.toLocalDate()) time else dateTime
            words.range(dateTime.format(fromLocal), endText.format(toLocal))
        }
    val original = originalTime(from, here, locale, time, words) ?: return startText
    return words.original(startText, original)
}

/** [p] as a clock time in [here]; null for a whole day. */
private fun localTime(
    p: EventPoint,
    here: ZoneId,
): LocalDateTime? =
    when (p) {
        is EventPoint.At -> LocalDateTime.ofInstant(p.instant, here)
        is EventPoint.Clock -> p.time
        is EventPoint.Day -> null
    }

/** The start as the invite gave it, "3:00 PM Berlin", when its zone's offset then isn't [here]'s; else null. */
private fun originalTime(
    p: EventPoint,
    here: ZoneId,
    locale: Locale,
    time: DateTimeFormatter,
    words: InviteWhenWords,
): String? =
    when (p) {
        is EventPoint.At -> {
            val zone = p.zone ?: return null
            if (zone.rules.getOffset(p.instant) == here.rules.getOffset(p.instant)) return null
            val name = p.label?.takeIf { it.isNotBlank() } ?: zone.getDisplayName(TextStyle.FULL, locale)
            words.zoned(time.format(LocalDateTime.ofInstant(p.instant, zone)), name)
        }
        // A zone the phone doesn't know: the time is shown as given, so only its zone's name is added.
        is EventPoint.Clock -> p.label?.takeIf { it.isNotBlank() }?.let { words.zoned(time.format(p.time), it) }
        is EventPoint.Day -> null
    }

/**
 * "Add to calendar" (#263): the event for the phone's calendar app to add, which asks first. No permission. Null
 * without a start, or when the start is in a zone the phone doesn't know: its moment can't be placed, and guessing
 * the phone's own zone would save it at the wrong time (#2039 self-review).
 */
internal fun addToCalendarIntent(
    card: InviteCard,
    here: ZoneId,
): Intent? {
    val start = card.start?.let(::eventPoint)?.takeUnless { it.unplaced() } ?: return null
    val end = card.end?.let(::eventPoint)?.takeUnless { it.unplaced() }
    val intent =
        Intent(Intent.ACTION_INSERT)
            .setData(CalendarContract.Events.CONTENT_URI)
            .putExtra(CalendarContract.Events.TITLE, card.title)
    if (card.location.isNotBlank()) intent.putExtra(CalendarContract.Events.EVENT_LOCATION, card.location)
    if (start is EventPoint.Day) {
        // Calendar's all-day events run from midnight UTC.
        intent.putExtra(CalendarContract.EXTRA_EVENT_ALL_DAY, true)
        intent.putExtra(CalendarContract.EXTRA_EVENT_BEGIN_TIME, start.date.atStartOfDay(ZoneOffset.UTC).toEpochMilli())
        // Exclusive, and at least a day: an end on or before the start (a broken invite) gives one day.
        val last = (end as? EventPoint.Day)?.date?.takeIf { it.isAfter(start.date) } ?: start.date.plusDays(1)
        intent.putExtra(CalendarContract.EXTRA_EVENT_END_TIME, last.atStartOfDay(ZoneOffset.UTC).toEpochMilli())
    } else {
        epochMillis(start, here)?.let { intent.putExtra(CalendarContract.EXTRA_EVENT_BEGIN_TIME, it) }
        end?.let { epochMillis(it, here) }?.let { intent.putExtra(CalendarContract.EXTRA_EVENT_END_TIME, it) }
    }
    return intent
}

private fun java.time.ZonedDateTime.toEpochMilli(): Long = toInstant().toEpochMilli()

/** A clock time in a named zone the phone doesn't know; a floating one (no name) is meant in the phone's zone. */
private fun EventPoint.unplaced(): Boolean = this is EventPoint.Clock && !label.isNullOrBlank()

private fun epochMillis(
    p: EventPoint,
    here: ZoneId,
): Long? =
    when (p) {
        is EventPoint.At -> p.instant.toEpochMilli()
        is EventPoint.Clock -> p.time.atZone(here).toEpochMilli()
        is EventPoint.Day -> null
    }

/** The card's heading for [method]. */
@StringRes
internal fun inviteHeading(method: InviteMethod): Int =
    when (method) {
        InviteMethod.REQUEST -> R.string.invite_heading_request
        InviteMethod.CANCEL -> R.string.invite_heading_cancel
        InviteMethod.REPLY -> R.string.invite_heading_reply
        InviteMethod.COUNTER -> R.string.invite_heading_counter
        InviteMethod.PUBLISH -> R.string.invite_heading_publish
    }

/** How the card says the user's [answer]. */
@StringRes
internal fun inviteAnswerText(answer: InviteAnswer): Int =
    when (answer) {
        InviteAnswer.ACCEPTED -> R.string.invite_you_accepted
        InviteAnswer.TENTATIVE -> R.string.invite_you_maybe
        InviteAnswer.DECLINED -> R.string.invite_you_declined
    }

/** The reply's subject and text for [answer], "Accepted: %1$s". */
@StringRes
internal fun inviteReplyText(answer: InviteAnswer): Int =
    when (answer) {
        InviteAnswer.ACCEPTED -> R.string.invite_reply_accepted
        InviteAnswer.TENTATIVE -> R.string.invite_reply_tentative
        InviteAnswer.DECLINED -> R.string.invite_reply_declined
    }

/** The snackbar's words when an answer wasn't sent. */
@StringRes
internal fun inviteRefusalText(reason: InviteRefusal): Int =
    when (reason) {
        InviteRefusal.NOT_ATTENDEE -> R.string.invite_failed_not_attendee
        InviteRefusal.NO_ORGANIZER -> R.string.invite_failed_no_organizer
        InviteRefusal.ALREADY_ANSWERED -> R.string.invite_failed_already
        InviteRefusal.EARLIER_SENDING -> R.string.invite_failed_earlier
        InviteRefusal.OTHER -> R.string.invite_failed
    }

/** The words for an RRULE's FREQ keyword; any other repeat is just "Repeats". */
@StringRes
internal fun inviteRepeats(freq: String): Int =
    when (freq.uppercase(Locale.ROOT)) {
        "DAILY" -> R.string.invite_repeats_daily
        "WEEKLY" -> R.string.invite_repeats_weekly
        "MONTHLY" -> R.string.invite_repeats_monthly
        "YEARLY" -> R.string.invite_repeats_yearly
        else -> R.string.invite_repeats
    }

/**
 * The invite card at the top of a message (#263): the event's title, time, place and organiser, and Accept, Maybe
 * and Decline when the account can answer, disabled while [waiting]; the answer shown is always the core's. Without
 * [onAnswer] (a conversation's card) the buttons are left out: answering is the full reader's.
 */
@Composable
internal fun InviteCardView(
    card: InviteCard,
    waiting: Boolean = false,
    onAnswer: ((InviteAnswer, String) -> Unit)? = null,
) {
    val context = LocalContext.current
    // Observed, so a language change re-formats the dates.
    val locale = LocalConfiguration.current.locales[0]
    val title = card.title.ifBlank { stringResource(R.string.invite_untitled) }
    val allDay = stringResource(R.string.invite_all_day)
    val range = stringResource(R.string.invite_range)
    val original = stringResource(R.string.invite_original_time)
    val zoned = stringResource(R.string.invite_time_in_zone)
    val words =
        InviteWhenWords(
            allDay = { String.format(locale, allDay, it) },
            range = { a, b -> String.format(locale, range, a, b) },
            original = { a, b -> String.format(locale, original, a, b) },
            zoned = { a, b -> String.format(locale, zoned, a, b) },
        )
    val here = ZoneId.systemDefault()
    Surface(
        color = inviteCardColor(MaterialTheme.colorScheme),
        contentColor = MaterialTheme.colorScheme.onSurface,
        shape = MaterialTheme.shapes.medium,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp).testTag(INVITE_CARD),
    ) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(stringResource(inviteHeading(card.method)), style = MaterialTheme.typography.labelLarge)
            Text(isolate(title), style = MaterialTheme.typography.titleMedium)
            if (card.cancelled) {
                Text(
                    stringResource(R.string.invite_cancelled),
                    color = MaterialTheme.colorScheme.error,
                    style = MaterialTheme.typography.bodyMedium,
                    modifier = Modifier.testTag(INVITE_CANCELLED),
                )
            }
            inviteWhen(card.start, card.end, here, locale, words)?.let {
                Text(it, style = MaterialTheme.typography.bodyMedium)
            }
            if (card.changedOccurrence) {
                Text(stringResource(R.string.invite_one_occurrence), style = MaterialTheme.typography.bodyMedium)
            } else {
                card.recurrence?.let {
                    Text(stringResource(inviteRepeats(it)), style = MaterialTheme.typography.bodyMedium)
                }
            }
            if (card.location.isNotBlank()) {
                Text(
                    stringResource(R.string.invite_place, isolate(card.location)),
                    style = MaterialTheme.typography.bodyMedium,
                )
            }
            card.organizer?.let { o ->
                // A blank address (one claiming another organisation by itself, #2672) shows the name alone.
                val who =
                    when {
                        o.name.isBlank() -> ltrIsolate(o.email)
                        o.email.isBlank() -> isolate(o.name)
                        else -> stringResource(R.string.invite_person, isolate(o.name), ltrIsolate(o.email))
                    }
                Text(stringResource(R.string.invite_organizer, who), style = MaterialTheme.typography.bodyMedium)
            }
            // Anyone can write the organiser; the From is what the sender checks show (#2667). The buttons stay.
            when (val sender = card.organiserSender) {
                is OrganiserSender.OtherOrganisation ->
                    InviteSenderLine(
                        stringResource(R.string.invite_organiser_mismatch, inviteSender(sender.from)),
                        warning = true,
                        tag = INVITE_ORGANISER_MISMATCH,
                    )
                // Another address of the organiser's organisation, such as one free-mail provider (#2670): named, neutrally.
                is OrganiserSender.SameOrganisation ->
                    InviteSenderLine(stringResource(R.string.invite_sent_by, inviteSender(sender.from)))
                // What the sender writes only changes the words (#2675): a SENT-BY naming the From, a shared calendar.
                is OrganiserSender.OnBehalf ->
                    InviteSenderLine(stringResource(R.string.invite_sent_for_organiser, inviteSender(sender.from)))
                is OrganiserSender.SharedCalendar ->
                    InviteSenderLine(
                        stringResource(R.string.invite_sent_for_shared_calendar, inviteSender(sender.from)),
                    )
                // The organiser's own organisation, but the sender check failed (#2675): evidence, so a warning.
                is OrganiserSender.CheckFailed ->
                    InviteSenderLine(
                        stringResource(R.string.invite_sender_check_failed, inviteSender(sender.from)),
                        warning = true,
                        tag = INVITE_SENDER_CHECK_FAILED,
                    )
                null -> Unit
            }
            InviteAnswerPart(card, waiting, title, onAnswer)
            if (!card.cancelled && card.method in CALENDAR_METHODS && addToCalendarIntent(card, here) != null) {
                TextButton(
                    onClick = { addToCalendar(context, card, here) },
                    modifier = Modifier.testTag(INVITE_ADD_TO_CALENDAR),
                ) { Text(stringResource(R.string.invite_add_to_calendar)) }
            }
        }
    }
}

/** The line under the organiser naming who sent the invite: in the error colour when [warning], else neutral. */
@Composable
private fun InviteSenderLine(
    text: String,
    warning: Boolean = false,
    tag: String = INVITE_SENT_BY,
) {
    Text(
        text,
        color = if (warning) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
        style = MaterialTheme.typography.bodyMedium,
        modifier = Modifier.testTag(tag),
    )
}

/** The sender an invite card names: [from], or "an unknown sender" when the card has none to show. */
@Composable
private fun inviteSender(from: String): String =
    if (from.isBlank()) stringResource(R.string.invite_unknown_sender) else ltrIsolate(from)

/**
 * The card's background (#2043): one the buttons' `outline` border meets 3:1 on in both themes (WCAG 2.2 SC
 * 1.4.11). Material's default `secondaryContainer` doesn't, in dark (2.2:1). `ContrastTest` checks it.
 */
internal fun inviteCardColor(scheme: ColorScheme): Color = scheme.surfaceContainer

/** The methods whose event can be added to the phone's calendar. */
private val CALENDAR_METHODS = setOf(InviteMethod.REQUEST, InviteMethod.PUBLISH)

/** The answer given, the guest-list note, or the buttons. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun InviteAnswerPart(
    card: InviteCard,
    waiting: Boolean,
    title: String,
    onAnswer: ((InviteAnswer, String) -> Unit)?,
) {
    if (card.cancelled) return
    // Always the core's: an answer given here shows once the card is read again, right after it's queued.
    val answer = card.myAnswer
    if (answer != null) {
        val said = stringResource(inviteAnswerText(answer))
        val text = if (!card.answerSent) stringResource(R.string.invite_answer_queued, said) else said
        Text(text, style = MaterialTheme.typography.titleSmall, modifier = Modifier.testTag(INVITE_ANSWER))
        return
    }
    if (card.method == InviteMethod.REQUEST && !card.isAttendee) {
        Text(stringResource(R.string.invite_not_attendee), style = MaterialTheme.typography.bodyMedium)
        return
    }
    if (!card.canReply || onAnswer == null) return
    // Sent to the organiser as the reply's subject and text: the plain title, no display isolates.
    val replies = InviteAnswer.entries.associateWith { stringResource(inviteReplyText(it), title) }
    FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        listOf(
            InviteAnswer.ACCEPTED to R.string.invite_accept,
            InviteAnswer.TENTATIVE to R.string.invite_maybe,
            InviteAnswer.DECLINED to R.string.invite_decline,
        ).forEach { (a, label) ->
            OutlinedButton(
                onClick = { onAnswer(a, replies.getValue(a)) },
                enabled = !waiting,
                border = outlinedButtonBorder(enabled = !waiting),
                modifier = Modifier.testTag(inviteButtonTag(a)),
            ) { Text(stringResource(label)) }
        }
    }
}

internal fun addToCalendar(
    context: Context,
    card: InviteCard,
    here: ZoneId,
) {
    val intent = addToCalendarIntent(card, here) ?: return
    try {
        context.startActivity(intent)
    } catch (_: ActivityNotFoundException) {
        Toast.makeText(context, R.string.invite_no_calendar, Toast.LENGTH_SHORT).show()
    } catch (_: RuntimeException) {
        // The sender wrote the title and place: a binder refusal of the intent mustn't crash the app (#3127).
        Toast.makeText(context, R.string.invite_cant_add, Toast.LENGTH_SHORT).show()
    }
}
