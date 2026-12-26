package app.mailcrane.settings.groups

import androidx.compose.runtime.Composable
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import app.mailcrane.R
import app.mailcrane.settings.AppearanceSettings
import app.mailcrane.settings.ChoiceOption
import app.mailcrane.settings.ChoiceRow
import app.mailcrane.settings.SectionHeading
import app.mailcrane.settings.SettingsScreenId
import app.mailcrane.settings.SwipeAction
import app.mailcrane.settings.SwipePreviewSection
import app.mailcrane.settings.SwipeSettings
import app.mailcrane.settings.SwitchRow
import app.mailcrane.settings.UNDO_SEND_CHOICES
import app.mailcrane.settings.swipeLabel
import app.mailcrane.settings.swipeOptions

/**
 * General (#1282): what Inbox and reading, Writing and Swipe actions had (#774), as four sections: Conversations,
 * Reading (mark as read, after moving, the view the app opens on), Writing ("Undo send", the forgotten-attachment
 * reminder) and Swipe actions.
 */
@Composable
internal fun GeneralScreen(
    a: AppearanceSettings,
    swipe: SwipeSettings,
    /** Null until read: the row shows no value and a tap opens nothing (#921). */
    undoSendSeconds: Int?,
    onUndoSendChange: (Int) -> Unit,
    /** Null until read, as [undoSendSeconds]. */
    attachmentReminder: Boolean?,
    onAttachmentReminderChange: (Boolean) -> Unit,
    sections: GroupSections,
    onBack: () -> Unit,
) {
    GroupScaffold(SettingsScreenId.General.title, onBack) {
        SectionHeading(R.string.settings_section_conversations)
        Highlightable(listOf("group_by_conversation")) {
            SwitchRow(
                title = R.string.settings_group_threads,
                summary = R.string.settings_group_threads_summary,
                checked = a.groupByConversation,
                onChange = a.onGroupByConversationChange,
            )
        }
        SectionHeading(R.string.settings_section_reading)
        Highlightable(listOf("mark_read_mode", "after_move_action")) { sections.reading() }
        sections.startView?.let { startView -> Highlightable(listOf("start_view")) { startView() } }
        SectionHeading(R.string.settings_section_writing)
        // One choice row (#1281).
        Highlightable(listOf("undo_send_seconds")) {
            ChoiceRow(
                title = stringResource(R.string.settings_undo_send_header),
                valueLabel = undoSendSeconds?.let { undoSendLabel(it) },
                options = UNDO_SEND_CHOICES.map { ChoiceOption(it, undoSendLabel(it)) },
                selected = undoSendSeconds,
                onSelect = onUndoSendChange,
            )
        }
        Highlightable(listOf("attachment_reminder")) {
            SwitchRow(
                title = R.string.settings_attachment_reminder,
                summary = R.string.settings_attachment_reminder_summary,
                checked = attachmentReminder,
                onChange = onAttachmentReminderChange,
            )
        }
        // The sample row's own "Swipe actions" heading opens the section, then one choice row per direction (#1281).
        SwipePreviewSection(swipe)
        Highlightable(listOf("swipe_right")) {
            SwipeChoice(R.string.settings_swipe_right, swipe.right, swipe.onRightChange)
        }
        Highlightable(listOf("swipe_left")) {
            SwipeChoice(R.string.settings_swipe_left, swipe.left, swipe.onLeftChange)
        }
    }
}

@Composable
private fun SwipeChoice(
    title: Int,
    /** Null until read: the row shows no value and a tap opens nothing (#921). */
    current: SwipeAction?,
    onChange: (SwipeAction) -> Unit,
) {
    ChoiceRow(
        title = stringResource(title),
        valueLabel = current?.let { stringResource(swipeLabel(it)) },
        options = swipeOptions(),
        selected = current,
        onSelect = onChange,
    )
}

/** "Off", or "10 seconds". */
@Composable
internal fun undoSendLabel(seconds: Int): String =
    if (seconds == 0) {
        stringResource(R.string.settings_undo_send_off)
    } else {
        pluralStringResource(R.plurals.settings_undo_send_seconds, seconds, seconds)
    }
