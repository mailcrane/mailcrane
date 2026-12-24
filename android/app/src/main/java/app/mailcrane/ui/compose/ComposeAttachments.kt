package app.mailcrane.ui.compose

import android.content.Context
import android.text.format.Formatter
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.InputChip
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.ui.text.isolate
import java.text.NumberFormat

/**
 * Attached files as chips (name, size, remove), then a forward's original files, removed the same way (#1349), with
 * the size warning (M2-04), and the notice naming picked files that weren't attached (#1315), which shows even when
 * nothing is attached. While a forward's files can't be listed yet, a line says they will be included. While shared or
 * picked files are still read, a row says so (#1959).
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun ComposeAttachments(
    state: ComposeUiState,
    onRemove: (Int) -> Unit,
    onDismissNotice: () -> Unit = {},
    onRemoveForwarded: (UInt) -> Unit = {},
) {
    if (state.attachNotice != null || state.attachDropped > 0) {
        AttachNotice(state.attachNotice.orEmpty(), state.attachDropped, onDismissNotice)
    }
    if (state.readsPending) ReadingFiles(state.filesBeingRead.coerceAtLeast(1), closing = state.closeWhenRead)
    val forwarded = state.keptForwarded
    val forwardedUnknown = state.forwardAttachmentsOf != null && state.forwardedFiles == null
    if (state.attachments.isEmpty() && forwarded.isEmpty() && !forwardedUnknown) return
    val context = LocalContext.current
    Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp).testTag("compose-attachments")) {
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            state.attachments.forEachIndexed { index, a ->
                val size = Formatter.formatShortFileSize(context, a.bytes.size.toLong())
                AttachmentChip(a.filename, size, enabled = !state.sending) { onRemove(index) }
            }
            // The sender's names, cleaned by the core and isolated here like the user's own (#711).
            forwarded.forEach { f ->
                val size = Formatter.formatShortFileSize(context, f.size.toLong())
                AttachmentChip(f.filename, size, enabled = !state.sending) { onRemoveForwarded(f.position) }
            }
        }
        if (forwardedUnknown) {
            Text(
                text = stringResource(R.string.compose_forward_attachments),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        if (state.attachmentsTooLarge) {
            Text(
                text = stringResource(R.string.compose_attachments_large),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.error,
            )
        }
    }
}

/**
 * Files still being read in (#1959, P3): why Send is off, shown at once with a progress indicator, and, after a close
 * that waits for them, that the draft is saved once they're in, so Back isn't left looking ignored. TalkBack reads
 * each change (P8).
 */
@Composable
private fun ReadingFiles(
    count: Int,
    closing: Boolean,
) {
    val text =
        if (closing) {
            pluralStringResource(R.plurals.compose_reading_files_closing, count, count)
        } else {
            pluralStringResource(R.plurals.compose_reading_files, count, count)
        }
    Row(
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(horizontal = 16.dp, vertical = 8.dp)
                .testTag("compose-reading-files")
                .semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
        Spacer(Modifier.width(12.dp))
        Text(
            text = text,
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

/** One file's chip: its name and size; tapping it removes the file. */
@Composable
private fun AttachmentChip(
    filename: String,
    size: String,
    enabled: Boolean,
    onRemove: () -> Unit,
) {
    val remove = stringResource(R.string.compose_remove_attachment, isolate(filename))
    InputChip(
        selected = false,
        onClick = onRemove,
        enabled = enabled,
        label = { Text("${isolate(filename)} · $size", maxLines = 1) },
        trailingIcon = {
            Icon(
                painterResource(R.drawable.ic_mc_close),
                contentDescription = remove,
                modifier = Modifier.size(18.dp),
            )
        },
    )
}

/**
 * The picked files that weren't attached, each with why (#1315): its size against the limit, or that it couldn't be
 * read. It stays until closed or the next pick (P3), and TalkBack reads it when it appears (P8). Names come from the
 * providing app: plain text, cut short, never interpreted.
 */
@Composable
private fun AttachNotice(
    refused: List<RefusedFile>,
    dropped: Int,
    onDismiss: () -> Unit,
) {
    val context = LocalContext.current
    val limit = Formatter.formatShortFileSize(context, MAX_ATTACHMENT_BYTES)
    val total = refused.size + dropped
    Row(
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(start = 16.dp, top = 8.dp)
                .testTag("compose-attach-notice"),
        verticalAlignment = Alignment.Top,
    ) {
        Column(
            Modifier
                .weight(1f)
                .padding(vertical = 4.dp)
                .semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite },
        ) {
            Text(
                text = pluralStringResource(R.plurals.compose_attach_refused, total, total),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.error,
            )
            refused.forEach { file ->
                Text(
                    text = refusedLine(file, limit, context),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                )
            }
            // With no refused file the first line already counts them: "and N more" would add the same ones twice.
            if (dropped > 0 && refused.isNotEmpty()) {
                Text(
                    text = pluralStringResource(R.plurals.compose_attach_dropped, dropped, dropped),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                )
            }
        }
        IconButton(onClick = onDismiss) {
            Icon(
                painterResource(R.drawable.ic_mc_close),
                contentDescription = stringResource(R.string.compose_attach_refused_dismiss),
            )
        }
    }
}

/** One refused file's line: its name, and why it wasn't attached. */
@Composable
private fun refusedLine(
    file: RefusedFile,
    limit: String,
    context: Context,
): String =
    when (file.reason) {
        RefusedReason.UNREADABLE -> stringResource(R.string.compose_attach_refused_unreadable, isolate(file.name))
        RefusedReason.TIMED_OUT -> stringResource(R.string.compose_attach_refused_timed_out, isolate(file.name))
        RefusedReason.ALREADY_ATTACHED -> stringResource(R.string.compose_attach_refused_duplicate, isolate(file.name))
        RefusedReason.NOT_ALLOWED -> stringResource(R.string.compose_attach_refused_not_allowed, isolate(file.name))
        RefusedReason.TOO_MANY ->
            stringResource(
                R.string.compose_attach_refused_too_many,
                isolate(file.name),
                NumberFormat.getIntegerInstance().format(MAX_SHARED_FILES),
            )
        RefusedReason.TOO_LARGE ->
            file.size?.let {
                stringResource(
                    R.string.compose_attach_refused_size,
                    isolate(file.name),
                    // Not rounded to whole MB, so a file just over the limit never reads as the limit itself.
                    Formatter.formatFileSize(context, it),
                    limit,
                )
            } ?: stringResource(R.string.compose_attach_refused_large, isolate(file.name), limit)
    }
