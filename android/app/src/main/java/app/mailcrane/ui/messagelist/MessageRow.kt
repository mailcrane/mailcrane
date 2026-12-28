package app.mailcrane.ui.messagelist

import android.content.res.Resources
import android.icu.util.TimeZone
import android.text.format.DateFormat
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Checkbox
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.SemanticsPropertyKey
import androidx.compose.ui.semantics.SemanticsPropertyReceiver
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDirection
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.mailcrane.R
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.settings.MailboxDensity
import app.mailcrane.ui.components.ColourFlagDots
import app.mailcrane.ui.components.SenderAvatar
import app.mailcrane.ui.components.colourFlagNames
import app.mailcrane.ui.message.drawnIcon
import app.mailcrane.ui.message.flagIcon
import app.mailcrane.ui.text.isolate
import app.mailcrane.ui.text.ltrIsolate
import app.mailcrane.ui.text.rowSubjectDirection
import app.mailcrane.ui.text.visibleName
import app.mailcrane.ui.text.withoutBidiControls
import app.mailcrane.ui.theme.LocalMailboxDensity
import java.time.DateTimeException
import java.time.Instant
import java.time.ZonedDateTime
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.util.Locale
import android.icu.text.DateFormat as IcuDateFormat

/**
 * One message in the list. Unread rows are bold with a dot; flag and attachment have icons, so no
 * state is shown by colour alone. TalkBack reads the whole row as one item. A [selected] row (M4-14) is
 * tinted.
 *
 * Comfortable density (M4-24, the default) leads with the sender's picture: tapping it ([onAvatarClick])
 * selects the row, and a selected row shows a check mark there. Compact has no picture, puts subject and
 * preview on one line and uses tighter padding; while [selecting] a checkbox replaces the unread dot.
 * [avatarName] is the name the picture's initials come from (a conversation passes its newest sender).
 * A conversation's message [count] goes at the end of the second line, under the date, so it takes no
 * width from the first line and the date lines up with every other row's (#392). [dateStyle] picks the
 * list's short date or, inside a conversation, the date with its time (#399).
 *
 * A [current] row is the message open in the other pane (#1450): it gets a tint and a bar on its start edge, so
 * it isn't told by colour alone, and TalkBack hears it as selected. While [selecting], the multi-select state is
 * what TalkBack hears and only picked rows are tinted, but the bar still shows.
 */
@Composable
fun MessageRow(
    message: MessageSummary,
    now: ZonedDateTime,
    locale: Locale,
    modifier: Modifier = Modifier,
    selecting: Boolean = false,
    selected: Boolean = false,
    onAvatarClick: (() -> Unit)? = null,
    avatarName: String = message.fromName,
    count: Int? = null,
    dateStyle: RowDateStyle = RowDateStyle.LIST,
    /**
     * Whether to mark the message's account: in the Unified Inbox, where rows come from several accounts.
     * A conversation is in one account, so its rows don't, although they know it (#571).
     */
    showAccount: Boolean = message.accountId != 0L,
    /**
     * The address of the message's account, looked up by its account id, never from the message's own headers
     * (#1420). Where [showAccount] marks the row, it is shown and read too, so the account isn't told by colour
     * alone; null (an account not loaded yet, or just removed) shows only the dot, as before.
     */
    accountLabel: String? = null,
    /** The message open in the other pane, in two- and three-pane layouts (#1450). */
    current: Boolean = false,
) {
    val comfortable = LocalMailboxDensity.current == MailboxDensity.COMFORTABLE
    val resources = LocalResources.current
    val sender = senderLabel(message, resources)
    // A placeholder for a message whose headers couldn't be read (#3214) has no subject of its own: it says so.
    val subject =
        shownSubject(
            message.subject,
            message.unreadable,
            noSubject = stringResource(R.string.message_no_subject),
            unreadableSubject = stringResource(R.string.message_unreadable_subject),
        )
    val account = remember(accountLabel, showAccount) { shownAccount(accountLabel, showAccount) }
    val is24Hour = DateFormat.is24HourFormat(LocalContext.current)
    val date =
        remember(message.date, now.toLocalDate(), now.zone, locale, dateStyle, is24Hour) {
            when (dateStyle) {
                RowDateStyle.LIST -> formatListDate(message.date, now, locale, is24Hour)
                RowDateStyle.CONVERSATION -> formatConversationDate(message.date, now, locale, is24Hour)
            }
        }
    val countLabel = count?.let { pluralStringResource(R.plurals.thread_a11y_count, it, it) }
    // Read without the isolate the row draws around it: what leaves the app holds none of ours (#1449, #1728).
    val spokenAccount = account?.let(::withoutBidiControls)
    val description = rowDescription(message, sender, subject, date, resources, selected, countLabel, spokenAccount)
    val unread = !message.isSeen
    val weight = if (unread) FontWeight.Bold else FontWeight.Normal
    val colors = MaterialTheme.colorScheme
    val muted = SpanStyle(color = colors.onSurfaceVariant, fontWeight = FontWeight.Normal)
    // In All inboxes the account's address, small and muted, leads the preview line (#1420). With no preview
    // (or in compact) it follows the subject in a Text of its own with a capped width, so a long address never
    // hides the subject and never adds a line.
    val accountStyle =
        MaterialTheme.typography.labelSmall
            .toSpanStyle()
            .copy(color = colors.onSurfaceVariant)
    // Compact: the subject and preview share one line. The preview is in an isolate of its own, so its text keeps
    // its own direction inside a line the subject's sets (an English preview's "!" stays at its end after an
    // Arabic subject) and its bidi controls can't reorder the subject (#3000).
    val subjectLine =
        buildAnnotatedString {
            append(subject)
            if (!comfortable && message.snippet.isNotBlank()) {
                withStyle(muted) {
                    append("  ")
                    append(isolate(message.snippet))
                }
            }
        }
    // Blank once its bidi controls are gone, as for the address: no empty isolate after " · ".
    val hasPreview = comfortable && withoutBidiControls(message.snippet).isNotBlank()
    // An isolated address doesn't count for the line's direction, so a line it leads takes the layout's: it stays on
    // the start side, as in the rows around it, even before an RTL preview in an LTR layout (#1728). The preview
    // beside it is in an isolate of its own, so its text keeps its own direction (a trailing "?" stays after "noon"
    // in an RTL layout), wherever a translation puts it. A preview alone keeps its own text's direction, as before.
    val previewDirection =
        when {
            account == null -> TextDirection.Unspecified
            LocalLayoutDirection.current == LayoutDirection.Rtl -> TextDirection.Rtl
            else -> TextDirection.Ltr
        }
    val subjectAccount = account.takeIf { !hasPreview }
    val accountTemplate = stringResource(R.string.message_row_account_preview)
    val isolatedSnippet = remember(message.snippet) { isolate(message.snippet) }
    val accountAndPreview =
        if (hasPreview && account != null) {
            stringResource(R.string.message_row_account_preview, account, isolatedSnippet)
        } else {
            null
        }
    val previewLine =
        when {
            !hasPreview -> null
            account == null || accountAndPreview == null -> AnnotatedString(message.snippet)
            else ->
                buildAnnotatedString {
                    append(accountAndPreview)
                    // The address keeps its own style wherever a translation puts it: it starts where the
                    // template's text before %1$s ends, once formatted.
                    val before = accountTemplate.indexOf("%1\$s")
                    if (before >= 0) {
                        val start =
                            String
                                .format(Locale.ROOT, accountTemplate.substring(0, before), account, isolatedSnippet)
                                .length
                        addStyle(accountStyle, start, start + account.length)
                    }
                }
        }
    // The address, the template's separator and the preview, drawn as three Texts (#1824): one line that mixed the
    // layout's direction with the preview's lost the start of a long LTR preview in an RTL layout off the screen's
    // edge, as the cut was worked out for the line's order, not the preview's. Apart, each is a paragraph in its
    // own direction, cut at its own end. Null when the template doesn't run address, separator, preview: that line
    // is drawn whole, as before.
    val previewSeparator =
        remember(accountTemplate) { previewSeparatorOf(accountTemplate) }.takeIf { accountAndPreview != null }
    // The preview drawn apart: a paragraph of its own takes its direction from its first strong letter, which an
    // isolate around it would hide, so it has none, and no bidi controls of its own either.
    val plainSnippet = remember(message.snippet) { withoutBidiControls(message.snippet) }
    val drawnPreviewLines =
        if (previewSeparator != null && account != null) {
            listOf(account, previewSeparator, plainSnippet).filter { it.isNotEmpty() }
        } else {
            listOfNotNull(previewLine?.text)
        }
    // Markers grow with the text, so they stay readable and aligned at large font sizes.
    val density = LocalDensity.current
    val iconSize = with(density) { 16.sp.toDp() }
    val dotSize = with(density) { 8.sp.toDp() }
    // Centres the dot on the sender line (titleSmall: 20sp line height).
    val dotTop = with(density) { 6.sp.toDp() }

    // The flagged star, drawn and given to tests from one value (#1370); none for an unflagged row.
    val star = ROW_FLAG_ICON.takeIf { message.isFlagged }
    // The sender's High priority (#264), likewise from one value; Normal and Low draw nothing.
    val priorityMark = rowPriorityIcon(message.priority)
    Row(
        modifier =
            modifier
                .fillMaxWidth()
                .clearAndSetSemantics {
                    contentDescription = description
                    // Selecting: picked or not. Otherwise only the open row says so; a "selected" of false on every
                    // other row would have TalkBack read "not selected" on each (#1450 self-review).
                    if (selecting) {
                        this.selected = selected
                    } else if (current) {
                        this.selected = true
                    }
                    rowLeading =
                        when {
                            comfortable && selected -> RowLeading.CHECK_MARK
                            comfortable -> RowLeading.PICTURE
                            selecting -> RowLeading.CHECKBOX
                            else -> RowLeading.UNREAD_DOT
                        }
                    rowLines = listOfNotNull(subjectLine.text, subjectAccount) + drawnPreviewLines
                    star?.let { drawnIcon = it }
                    priorityMark?.let { rowPriority = it }
                }.then(
                    when {
                        selected -> Modifier.background(colors.secondaryContainer)
                        // While selecting, only the picked rows are tinted, so the open one doesn't look picked.
                        current && !selecting -> Modifier.background(colors.surfaceContainerHighest)
                        else -> Modifier
                    },
                ).then(if (current) Modifier.currentBar(colors.primary) else Modifier)
                .padding(
                    start = 8.dp,
                    end = 16.dp,
                    top = if (comfortable) 10.dp else 6.dp,
                    bottom = if (comfortable) 10.dp else 6.dp,
                ),
        verticalAlignment = Alignment.Top,
    ) {
        if (comfortable) {
            // The unread dot stays beside the picture, so read state isn't only bold text.
            Box(
                modifier = Modifier.width(dotSize + 4.dp).padding(top = dotTop),
                contentAlignment = Alignment.CenterStart,
            ) {
                if (unread) {
                    Box(Modifier.size(dotSize).background(colors.primary, CircleShape))
                }
            }
            Box(Modifier.padding(end = 12.dp)) {
                SenderAvatar(
                    name = avatarName,
                    address = message.fromAddr,
                    selected = selected,
                    onClick = onAvatarClick,
                )
                // In the Unified Inbox the account colour sits on the picture's edge (M4-01), offset outward
                // so it never covers the initials. Fixed in dp, like the circle, whatever the font scale.
                if (showAccount) {
                    Box(
                        modifier =
                            Modifier
                                .align(Alignment.BottomEnd)
                                .offset(x = CORNER_DOT_OFFSET, y = CORNER_DOT_OFFSET)
                                .size(CORNER_DOT_RING)
                                .background(colors.surface, CircleShape),
                        contentAlignment = Alignment.Center,
                    ) {
                        app.mailcrane.ui.components
                            .AccountDot(message.accountColor.toInt(), size = CORNER_DOT)
                    }
                }
            }
        } else if (selecting) {
            // Not clickable itself: the row handles taps, so the target stays the whole row.
            Box(Modifier.padding(end = 8.dp), contentAlignment = Alignment.Center) {
                Checkbox(checked = selected, onCheckedChange = null)
            }
        } else {
            Box(
                modifier = Modifier.width(16.dp + dotSize / 2).padding(top = dotTop),
                contentAlignment = Alignment.Center,
            ) {
                if (unread) {
                    Box(Modifier.size(dotSize).background(colors.primary, CircleShape))
                }
            }
        }
        Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            SenderDateLine(
                sender = sender,
                date = date,
                unread = unread,
                // In the Unified Inbox, which account it came to (M4-01); on the picture when there is one.
                accountDot =
                    if (showAccount && !comfortable) {
                        {
                            app.mailcrane.ui.components
                                .AccountDot(message.accountColor.toInt(), size = dotSize)
                        }
                    } else {
                        null
                    },
            )
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    text = subjectLine,
                    modifier = Modifier.weight(1f),
                    // "Re: " doesn't set an Arabic or Hebrew subject's direction (#1868), and with no prefix its
                    // own first strong character does, not the layout (#3000); never the compact preview after it.
                    style =
                        MaterialTheme.typography.bodyMedium.let { style ->
                            rowSubjectDirection(subject)?.let { style.copy(textDirection = it) } ?: style
                        },
                    fontWeight = weight,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                if (subjectAccount != null) {
                    // Cut in the middle, so both the mailbox and the domain stay readable (#1420).
                    Text(
                        text = subjectAccount,
                        modifier = Modifier.padding(start = 6.dp).widthIn(max = ACCOUNT_MAX_WIDTH),
                        style = MaterialTheme.typography.labelSmall,
                        color = colors.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.MiddleEllipsis,
                    )
                }
                if (priorityMark != null) {
                    // Named in the row's description (P8); a shape, not a colour, tells it apart.
                    Icon(
                        painter = painterResource(priorityMark),
                        contentDescription = null,
                        modifier = Modifier.padding(start = 6.dp).size(iconSize),
                        tint = colors.error,
                    )
                }
                if (message.hasAttachments) {
                    Icon(
                        painter = painterResource(R.drawable.ic_mc_attach),
                        contentDescription = null,
                        modifier = Modifier.padding(start = 6.dp).size(iconSize),
                        tint = colors.onSurfaceVariant,
                    )
                }
                if (star != null) {
                    Icon(
                        painter = painterResource(star),
                        contentDescription = null,
                        modifier = Modifier.padding(start = 6.dp).size(iconSize),
                        tint = colors.primary,
                    )
                }
                // Colour flags (#262): named in the row's description, not by the dots.
                ColourFlagDots(message.colourFlags, Modifier.padding(start = 6.dp))
                if (count != null) {
                    // TalkBack reads it from the row's description, so it has none of its own.
                    Text(
                        text = count.toString(),
                        modifier = Modifier.padding(start = 8.dp),
                        style = MaterialTheme.typography.labelLarge,
                        color = colors.onSurfaceVariant,
                        maxLines = 1,
                    )
                }
            }
            if (previewLine != null && previewSeparator != null && account != null) {
                // The address on the layout's start side, capped and cut in the middle as in a compact row, so the
                // preview always keeps most of the line; then the preview in what's left, cut at its own end
                // (#1824). Each Text has one direction, so neither loses its start off the edge.
                Row(Modifier.fillMaxWidth()) {
                    Text(
                        text = account,
                        modifier = Modifier.alignByBaseline().widthIn(max = ACCOUNT_MAX_WIDTH),
                        style = MaterialTheme.typography.labelSmall.copy(textDirection = TextDirection.Ltr),
                        color = colors.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.MiddleEllipsis,
                    )
                    Text(
                        text = previewSeparator,
                        modifier = Modifier.alignByBaseline().padding(horizontal = 4.dp),
                        style = MaterialTheme.typography.bodySmall,
                        color = colors.onSurfaceVariant,
                        maxLines = 1,
                    )
                    Text(
                        text = plainSnippet,
                        modifier = Modifier.weight(1f, fill = false).alignByBaseline(),
                        style = MaterialTheme.typography.bodySmall.copy(textDirection = TextDirection.Content),
                        color = colors.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            } else if (previewLine != null) {
                // Ellipsised at the end: a long address at large text cuts the preview, never the date's line.
                Text(
                    text = previewLine,
                    style = MaterialTheme.typography.bodySmall.copy(textDirection = previewDirection),
                    color = colors.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
    }
}

/**
 * A row's sender and date (#1485). They share a line, the date at the end, when the sender then keeps at least its
 * own width or half the line, whichever is less. Otherwise (a long conversation date at 200 % text) the date moves
 * under the sender, start-aligned, and may wrap to two lines, then ends in an ellipsis rather than a cut. The sender is one line with an
 * ellipsis either way. Decided at each measure, so a font scale change takes effect at once.
 */
@Composable
internal fun SenderDateLine(
    sender: String,
    date: String,
    unread: Boolean,
    modifier: Modifier = Modifier,
    accountDot: (@Composable () -> Unit)? = null,
) {
    val weight = if (unread) FontWeight.Bold else FontWeight.Normal
    val colors = MaterialTheme.colorScheme
    Layout(
        contents =
            listOf(
                {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        if (accountDot != null) {
                            Box(Modifier.padding(end = 6.dp)) { accountDot() }
                        }
                        Text(
                            text = sender,
                            style = MaterialTheme.typography.titleSmall,
                            fontWeight = weight,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                },
                {
                    Text(
                        text = date,
                        style = MaterialTheme.typography.labelMedium,
                        fontWeight = weight,
                        color = if (unread) colors.primary else colors.onSurfaceVariant,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                },
            ),
        modifier = modifier,
    ) { (senderMeasurables, dateMeasurables), constraints ->
        val senderMeasurable = senderMeasurables.first()
        val dateMeasurable = dateMeasurables.first()
        val gap = SENDER_DATE_GAP.roundToPx()
        val senderWidth = senderMeasurable.maxIntrinsicWidth(Constraints.Infinity)
        val dateWidth = if (date.isEmpty()) 0 else dateMeasurable.maxIntrinsicWidth(Constraints.Infinity)
        val dateGap = if (dateWidth > 0) gap else 0
        val width =
            if (constraints.hasBoundedWidth) constraints.maxWidth else senderWidth + dateGap + dateWidth
        val oneLine = sharesALine(width, senderWidth, dateWidth, gap)
        if (oneLine) {
            val datePlaceable = dateMeasurable.measure(Constraints(maxWidth = dateWidth.coerceAtMost(width)))
            val room = (width - datePlaceable.width - dateGap).coerceAtLeast(0)
            val senderPlaceable = senderMeasurable.measure(Constraints(maxWidth = room))
            val height = maxOf(senderPlaceable.height, datePlaceable.height)
            layout(width, height) {
                senderPlaceable.placeRelative(0, (height - senderPlaceable.height) / 2)
                datePlaceable.placeRelative(width - datePlaceable.width, (height - datePlaceable.height) / 2)
            }
        } else {
            val senderPlaceable = senderMeasurable.measure(Constraints(maxWidth = width))
            val datePlaceable = dateMeasurable.measure(Constraints(maxWidth = width))
            layout(width, senderPlaceable.height + datePlaceable.height) {
                senderPlaceable.placeRelative(0, 0)
                datePlaceable.placeRelative(0, senderPlaceable.height)
            }
        }
    }
}

/**
 * Whether a sender [senderWidth] wide and a date [dateWidth] wide share a line [width] wide with [gap] between them
 * (#1485): yes when the date is empty, or when the sender's room is at least its own width or half the line.
 */
internal fun sharesALine(
    width: Int,
    senderWidth: Int,
    dateWidth: Int,
    gap: Int,
): Boolean = dateWidth == 0 || width - dateWidth - gap >= minOf(senderWidth, width / 2)

private val SENDER_DATE_GAP = 8.dp

/** The Unified Inbox account dot on a picture: its size, the surface ring around it, and how far it sits out. */
private val CORNER_DOT = 10.dp
private val CORNER_DOT_RING = 14.dp
private val CORNER_DOT_OFFSET = 4.dp

/**
 * The widest a row's account address gets beside the subject or the preview, so that keeps most of the line (#1420,
 * #1824).
 */
private val ACCOUNT_MAX_WIDTH = 120.dp

/** Which date a row shows: the list's short one, or a conversation's with the time (#399). */
enum class RowDateStyle { LIST, CONVERSATION }

/** A flagged row's star: filled, as the reader shows a flagged message (#1370). An unflagged row shows none. */
internal val ROW_FLAG_ICON = flagIcon(flagged = true)

/**
 * The icon a row draws for the sender's [priority] (#264): High only. Low isn't worth a mark, and the sender sets
 * it, so the marker stays modest: it never sorts or notifies differently.
 */
internal fun rowPriorityIcon(priority: Priority): Int? =
    R.drawable.ic_mc_priority_high.takeIf {
        priority ==
            Priority.HIGH
    }

/** The priority icon a row draws (#264); for tests only, since TalkBack reads it in the row's description. */
internal val RowPriorityKey = SemanticsPropertyKey<Int>("RowPriority")
internal var SemanticsPropertyReceiver.rowPriority by RowPriorityKey

/** What leads a message row (M4-24); for tests only, since TalkBack reads the row as one item. */
enum class RowLeading { PICTURE, CHECK_MARK, CHECKBOX, UNREAD_DOT }

internal val RowLeadingKey = SemanticsPropertyKey<RowLeading>("RowLeading")
internal var SemanticsPropertyReceiver.rowLeading by RowLeadingKey

/**
 * The row's subject and preview lines as it draws them; for tests only, since TalkBack reads the description. The
 * row clears its children's semantics (one item for TalkBack), so the drawn Texts carry no text of their own in the
 * merged tree; a test finds one in the unmerged tree, by its text, only to read its layout. The block runs only when
 * semantics are read (an accessibility service or a test).
 */
internal val RowLinesKey = SemanticsPropertyKey<List<String>>("RowLines")
internal var SemanticsPropertyReceiver.rowLines by RowLinesKey

/** How wide the bar on a [MessageRow]'s start edge is when its message is open in the other pane (#1450). */
internal val CurrentBarWidth = 4.dp

/** The bar on the start edge, full height: the right edge in a right-to-left layout. */
internal fun Modifier.currentBar(color: Color): Modifier =
    drawBehind {
        val width = CurrentBarWidth.toPx()
        val x = if (layoutDirection == LayoutDirection.Rtl) size.width - width else 0f
        drawRect(color, topLeft = Offset(x, 0f), size = Size(width, size.height))
    }

/** Each account's address by its id, for the rows of All inboxes and search across every account (#1420). */
internal fun accountLabels(accounts: List<AccountSummary>): Map<Long, String> = accounts.associate { it.id to it.email }

/**
 * The account's address as a row shows and reads it (#1420): only where the row marks its account ([showAccount])
 * and the address is known. It is in a left-to-right isolate ([ltrIsolate]: LRI … PDI), as other addresses are
 * (#1449): an address reads left to right in any layout, and the isolate keeps its order apart from the preview or
 * subject beside it, which an embedding would not (#1728).
 */
internal fun shownAccount(
    accountLabel: String?,
    showAccount: Boolean,
): String? =
    // Blank once its bidi controls are gone: no empty isolate before " · ". (ltrIsolate drops only the embeddings,
    // overrides and isolates among them; a mark it keeps is invisible, so the check drops those too.)
    accountLabel?.takeIf { showAccount && withoutBidiControls(it).isNotBlank() }?.let(::ltrIsolate)

/** The sender's name, else their address, else "Unknown sender". A name with nothing visible is no name (#2288). */
internal fun senderLabel(
    message: MessageSummary,
    resources: Resources,
): String =
    visibleName(message.fromName).ifEmpty { message.fromAddr }.ifBlank {
        resources.getString(R.string.message_unknown_sender)
    }

/**
 * What TalkBack reads, e.g. "Unread. From Ana. Subject: Lunch. 10:42. Has attachment.", led by "Selected.".
 * In All inboxes [accountLabel] adds "Account ana@example.org." before a conversation's count (#1420). The row passes
 * it without the isolate it draws around it, so TalkBack and braille displays get no bidi controls of ours (#1728).
 */
internal fun rowDescription(
    message: MessageSummary,
    sender: String,
    subject: String,
    date: String,
    resources: Resources,
    selected: Boolean = false,
    countLabel: String? = null,
    accountLabel: String? = null,
): String =
    buildList {
        if (selected) add(resources.getString(R.string.message_a11y_selected))
        if (!message.isSeen) add(resources.getString(R.string.message_a11y_unread))
        if (message.priority == Priority.HIGH) add(resources.getString(R.string.message_a11y_high_priority))
        if (message.isFlagged) add(resources.getString(R.string.message_a11y_flagged))
        if (message.colourFlags.isNotEmpty()) {
            val names = colourFlagNames(message.colourFlags, resources)
            add(resources.getString(R.string.message_a11y_colour_flags, names))
        }
        add(resources.getString(R.string.message_a11y_from, sender))
        add(resources.getString(R.string.message_a11y_subject, subject))
        if (date.isNotEmpty()) add(resources.getString(R.string.message_a11y_date, date))
        if (message.hasAttachments) add(resources.getString(R.string.message_a11y_attachment))
        if (accountLabel != null) add(resources.getString(R.string.message_a11y_account, accountLabel))
        if (countLabel != null) add(resources.getString(R.string.message_a11y_count, countLabel))
    }.joinToString(" ")

/**
 * The list date for [epochSeconds]: the time if it is today, the weekday if it is in the last
 * week, otherwise a short date, in [locale] and [now]'s time zone. Empty for a date outside the
 * years 1 to 9999 (the value comes from the message and may be anything). Today's time follows
 * [is24Hour], the device's 12/24-hour setting, through the locale's own ICU pattern (#509), as
 * conversation dates do; when it isn't given, the locale's default.
 */
internal fun formatListDate(
    epochSeconds: Long,
    now: ZonedDateTime,
    locale: Locale,
    is24Hour: Boolean? = null,
): String =
    try {
        val seconds = epochSeconds.coerceIn(Instant.MIN.epochSecond, Instant.MAX.epochSecond)
        val time = Instant.ofEpochSecond(seconds).atZone(now.zone)
        if (time.year !in 1..9999) return ""
        val day = time.toLocalDate()
        val today = now.toLocalDate()
        when {
            day == today && is24Hour != null -> formatSkeleton(time, if (is24Hour) "Hm" else "hm", locale)
            day == today -> DateTimeFormatter.ofLocalizedTime(FormatStyle.SHORT).withLocale(locale).format(time)
            day.isBefore(today) && day.isAfter(today.minusDays(7)) ->
                DateTimeFormatter.ofPattern("EEE").withLocale(locale).format(time)
            else -> DateTimeFormatter.ofLocalizedDate(FormatStyle.SHORT).withLocale(locale).format(time)
        }
    } catch (_: DateTimeException) {
        ""
    } catch (_: ArithmeticException) {
        ""
    }

/** [time] in [locale]'s own pattern for the ICU [skeleton], in [time]'s zone. */
private fun formatSkeleton(
    time: ZonedDateTime,
    skeleton: String,
    locale: Locale,
): String {
    val format = IcuDateFormat.getInstanceForSkeleton(skeleton, locale)
    format.timeZone = TimeZone.getTimeZone(time.zone.id)
    return format.format(java.util.Date(time.toInstant().toEpochMilli()))
}

/**
 * A message's date inside a conversation, with its time (#399): the time if it is today, the weekday
 * and time in the last week, otherwise the short date and time, in [locale] and [now]'s time zone.
 * [is24Hour] is the device's 12/24-hour setting; each pattern is the locale's own for an ICU skeleton
 * (`Hm` or `hm`, with `EEE` or `yMd`), so nothing is hard-coded. Empty for a date outside the years
 * 1 to 9999, as in [formatListDate].
 */
internal fun formatConversationDate(
    epochSeconds: Long,
    now: ZonedDateTime,
    locale: Locale,
    is24Hour: Boolean,
): String =
    try {
        val seconds = epochSeconds.coerceIn(Instant.MIN.epochSecond, Instant.MAX.epochSecond)
        val time = Instant.ofEpochSecond(seconds).atZone(now.zone)
        if (time.year !in 1..9999) return ""
        val day = time.toLocalDate()
        val today = now.toLocalDate()
        val clock = if (is24Hour) "Hm" else "hm"
        val skeleton =
            when {
                day == today -> clock
                day.isBefore(today) && day.isAfter(today.minusDays(7)) -> "EEE$clock"
                else -> "yMd$clock"
            }
        formatSkeleton(time, skeleton, locale)
    } catch (_: DateTimeException) {
        ""
    } catch (_: ArithmeticException) {
        ""
    }

/**
 * What [template] ("%1$s · %2$s") puts between the address and the preview, trimmed ("·"), for a row that draws
 * them apart (#1824): null unless the template is the address, that separator and the preview, in that order.
 */
internal fun previewSeparatorOf(template: String): String? {
    val account = "%1\$s"
    val preview = "%2\$s"
    if (!template.startsWith(account) || !template.endsWith(preview)) return null
    if (template.length < account.length + preview.length) return null
    val between = template.substring(account.length, template.length - preview.length)
    // A literal "%" in the separator is written "%%"; any other format would need arguments it doesn't get.
    if (between.replace("%%", "").contains('%')) return null
    return between.replace("%%", "%").trim()
}

/**
 * The subject a row, the open message or the widget shows: [unreadableSubject] for a placeholder whose headers couldn't
 * be read (#3214, #3219 review), [noSubject] for a blank one.
 */
internal fun shownSubject(
    subject: String,
    unreadable: Boolean,
    noSubject: String,
    unreadableSubject: String,
): String =
    when {
        unreadable -> unreadableSubject
        subject.isBlank() -> noSubject
        else -> subject
    }
