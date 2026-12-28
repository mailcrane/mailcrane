package app.mailcrane.ui.message

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.os.Build
import android.widget.Toast
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextDirection
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.core.LinkWarning
import app.mailcrane.ui.text.ltrIsolate

/** [url] as the dialog shows it: no bidi control or zero-width character reorders or hides part of it (#1964). */
internal fun shownLinkUrl(url: String): String = dropLinkStops(url)

/**
 * [url] as the dialog's URL line shows it: [shownLinkUrl], cut ([shownLink], #3127). The cut is cleaned again: it can
 * split a flag's tag sequence and leave tags that draw as nothing (#3159 review).
 */
internal fun shownPreviewUrl(url: String): String = shownLinkUrl(shownLink(shownLinkUrl(url)))

/**
 * Shows where a link goes before it opens (M5-07). Everything shown, the host and each warning,
 * comes from the core's `check_link`; this only draws it. A hint, never a block: Open is always
 * there, except for links that aren't web links and links too long to hand over (#3127), which
 * have no Copy either. The URL is shown cut ([shownLink]). [onCopyFailed] shows the notice when
 * the clipboard refused the copy.
 */
@Composable
fun LinkPreviewDialog(
    preview: LinkPreview,
    onOpen: () -> Unit,
    onDismiss: () -> Unit,
    onCopyFailed: () -> Unit,
    copy: (Context, String) -> Boolean = ::copyLink,
) {
    val context = LocalContext.current
    // Both cut (#3127): a sender's link, and so its host, can be of any length.
    val host = shownLink(preview.check.displayHost)
    // Worked out once for each link, which can be of any length.
    val shown = remember(preview.url) { shownPreviewUrl(preview.url) }
    // Over the cap, the app's own warning replaces the core's milder "very long" one (#3127).
    val warnings = if (preview.tooLong) preview.check.warnings - LinkWarning.TooLong else preview.check.warnings
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.link_preview_title)) },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState())) {
                // First, so the reason there's no Open or Copy isn't scrolled away under the cut URL (#3127 self-review).
                if (preview.tooLong) {
                    Text(
                        stringResource(R.string.link_warning_too_long_to_open),
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.error,
                        modifier = Modifier.padding(bottom = 12.dp),
                    )
                }
                Text(stringResource(R.string.link_preview_host_label), style = MaterialTheme.typography.labelMedium)
                // A host and a URL are always LTR, whatever the layout (#1449).
                Text(
                    host.ifEmpty { shown },
                    style = MaterialTheme.typography.headlineSmall.copy(textDirection = TextDirection.Ltr),
                )
                Text(
                    shown,
                    style = MaterialTheme.typography.bodySmall.copy(textDirection = TextDirection.Ltr),
                    modifier = Modifier.padding(top = 8.dp),
                )
                // What the line above dropped, so "/log\u200Bin" isn't taken for "/login" (#3159).
                if (preview.hiddenChars) {
                    Text(
                        stringResource(R.string.link_warning_hidden_characters),
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.error,
                        modifier = Modifier.padding(top = 12.dp),
                    )
                }
                for (warning in warnings) {
                    Text(
                        warningText(warning, host),
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.error,
                        modifier = Modifier.padding(top = 12.dp),
                    )
                }
            }
        },
        confirmButton = {
            if (LinkWarning.UnsupportedScheme !in preview.check.warnings && !preview.tooLong) {
                TextButton(onClick = onOpen) { Text(stringResource(R.string.link_preview_open)) }
            }
        },
        dismissButton = {
            Column {
                if (!preview.tooLong) {
                    TextButton(onClick = {
                        // The URL Open goes to, as it is: a pasted link opens the same page (#1964 self-review).
                        val copied = copy(context, preview.url)
                        onDismiss()
                        if (!copied) onCopyFailed()
                    }) { Text(stringResource(R.string.link_preview_copy)) }
                }
                TextButton(onClick = onDismiss) { Text(stringResource(R.string.link_preview_cancel)) }
            }
        },
    )
}

/** A [LinkWarning] as the user reads it; the Unsubscribe confirmation shows the same ones (#2582). */
@Composable
internal fun warningText(
    warning: LinkWarning,
    host: String,
): String =
    when (warning) {
        LinkWarning.UnsupportedScheme -> stringResource(R.string.link_warning_unsupported)
        LinkWarning.MixedScript -> stringResource(R.string.link_warning_mixed_script)
        LinkWarning.LookalikeHost -> stringResource(R.string.link_warning_lookalike)
        is LinkWarning.TextHostMismatch ->
            stringResource(R.string.link_warning_mismatch, ltrIsolate(warning.textHost), ltrIsolate(host))
        LinkWarning.IpAddress -> stringResource(R.string.link_warning_ip)
        LinkWarning.UserInfo -> stringResource(R.string.link_warning_userinfo, ltrIsolate(host))
        LinkWarning.Http -> stringResource(R.string.link_warning_http)
        LinkWarning.TooLong -> stringResource(R.string.link_warning_too_long)
        LinkWarning.TextNotChecked -> stringResource(R.string.link_warning_text_not_checked)
    }

/**
 * Puts [url] on the clipboard. False when that failed (#3127): `setPrimaryClip` is a binder call, and the platform
 * rethrows a refused one as a `RuntimeException`, which is caught here rather than crashing the app.
 */
internal fun copyLink(
    context: Context,
    url: String,
): Boolean {
    val clipboard = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager ?: return false
    return copyLinkWith(context, url, clipboard::setPrimaryClip)
}

/** [copyLink] through [setClip], which the tests make refuse. */
internal fun copyLinkWith(
    context: Context,
    url: String,
    setClip: (ClipData) -> Unit,
): Boolean {
    try {
        setClip(ClipData.newPlainText(null, url))
    } catch (_: RuntimeException) {
        return false
    }
    // Android 13 and later confirm a copy themselves.
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
        Toast.makeText(context, R.string.link_preview_copied, Toast.LENGTH_SHORT).show()
    }
    return true
}
