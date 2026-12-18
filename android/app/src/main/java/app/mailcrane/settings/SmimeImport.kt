package app.mailcrane.settings

import android.content.Context
import android.net.Uri
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Checkbox
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.SecureFlagPolicy
import app.mailcrane.R
import app.mailcrane.security.SecureWindowWhileShown
import dagger.Binds
import dagger.Module
import dagger.hilt.InstallIn
import dagger.hilt.android.qualifiers.ApplicationContext
import dagger.hilt.components.SingletonComponent
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.IOException
import java.io.InputStream
import javax.inject.Inject

/** The largest certificate file the import reads (#669): a real `.p12` is a few kilobytes. */
internal const val SMIME_FILE_CAP = 1024 * 1024

/** The MIME types the file picker offers: `.p12`/`.pfx` files often come without a type, hence the last. */
internal val SMIME_FILE_TYPES = arrayOf("application/x-pkcs12", "application/octet-stream", "*/*")

/** What reading a picked certificate file gave. */
sealed interface SmimeFileRead {
    /** The file's bytes: the caller zeroes them once it is done. */
    class Bytes(
        val bytes: ByteArray,
    ) : SmimeFileRead

    /** Over [SMIME_FILE_CAP]. */
    data object TooBig : SmimeFileRead

    /** It couldn't be opened or read. */
    data object Unreadable : SmimeFileRead
}

/** Reads the file the picker returned, once, at most [SMIME_FILE_CAP] bytes. An interface for tests. */
interface SmimeFileSource {
    suspend fun read(uri: Uri): SmimeFileRead
}

/** Reads through the content resolver, which needs no storage permission for a picked document. */
class ContentSmimeFileSource
    @Inject
    constructor(
        @ApplicationContext private val context: Context,
    ) : SmimeFileSource {
        private val io: CoroutineDispatcher = Dispatchers.IO

        override suspend fun read(uri: Uri): SmimeFileRead =
            withContext(io) {
                try {
                    context.contentResolver.openInputStream(uri)?.use { readCapped(it) } ?: SmimeFileRead.Unreadable
                } catch (_: IOException) {
                    SmimeFileRead.Unreadable
                } catch (_: SecurityException) {
                    // The grant was revoked, or the provider refuses.
                    SmimeFileRead.Unreadable
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (_: Exception) {
                    // A provider's own fault (IllegalArgumentException, UnsupportedOperationException...): the file
                    // comes from outside the app, so it never crashes it.
                    SmimeFileRead.Unreadable
                }
            }
    }

/**
 * Reads [input] to its end, or [cap] + 1 bytes, whichever comes first: more than [cap] is [SmimeFileRead.TooBig].
 * The working buffer is zeroed before it is dropped, so no copy of the key file outlives the call but the one returned.
 */
internal fun readCapped(
    input: InputStream,
    cap: Int = SMIME_FILE_CAP,
): SmimeFileRead {
    val buffer = ByteArray(cap + 1)
    try {
        var filled = 0
        while (filled < buffer.size) {
            val n = input.read(buffer, filled, buffer.size - filled)
            if (n < 0) break
            if (n == 0) {
                // A stream that breaks InputStream's contract (another app's provider): one byte at a time, which
                // must block or end, so the loop always moves on or stops.
                val b = input.read()
                if (b < 0) break
                buffer[filled++] = b.toByte()
                continue
            }
            filled += n
        }
        return if (filled > cap) SmimeFileRead.TooBig else SmimeFileRead.Bytes(buffer.copyOf(filled))
    } finally {
        buffer.fill(0)
    }
}

@Module
@InstallIn(SingletonComponent::class)
abstract class SmimeFileSourceModule {
    @Binds
    abstract fun bindSmimeFileSource(source: ContentSmimeFileSource): SmimeFileSource
}

internal const val SMIME_PASSWORD_DIALOG_TAG = "smime-password-dialog"
internal const val SMIME_PASSWORD_FIELD_TAG = "smime-password-field"
internal const val SMIME_NO_PASSWORD_TAG = "smime-no-password"
internal const val SMIME_IMPORT_BUTTON_TAG = "smime-import-button"

/**
 * The certificate file's password (#669). The field lives only in this composition: never in saved state, so a
 * rotation keeps the dialog (the view model's [prompt]) and empties the field, and each wrong password
 * ([SmimePasswordPrompt.attempt]) empties it too. No autofill hint: it is a file's password, not an account's. The
 * dialog's window and the screen under it are secure (FLAG_SECURE), so neither shows in screenshots or Recents.
 */
@Composable
internal fun SmimePasswordDialog(
    prompt: SmimePasswordPrompt,
    onImport: (password: String) -> Unit,
    onCancel: () -> Unit,
) {
    SecureWindowWhileShown()
    var password by remember(prompt.attempt) { mutableStateOf("") }
    var noPassword by remember(prompt.attempt) { mutableStateOf(false) }
    var shown by remember { mutableStateOf(false) }
    val busy = prompt.importing
    val canImport = !busy && (noPassword || password.isNotEmpty())
    AlertDialog(
        onDismissRequest = { if (!busy) onCancel() },
        properties = DialogProperties(securePolicy = SecureFlagPolicy.SecureOn),
        modifier = Modifier.testTag(SMIME_PASSWORD_DIALOG_TAG),
        title = { Text(stringResource(R.string.smime_password_title)) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(stringResource(R.string.smime_password_explain))
                if (prompt.wrongPassword) {
                    Text(
                        stringResource(R.string.smime_failure_wrong_password),
                        color = MaterialTheme.colorScheme.error,
                        modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                    )
                }
                OutlinedTextField(
                    value = password,
                    onValueChange = { password = it },
                    label = { Text(stringResource(R.string.smime_password)) },
                    singleLine = true,
                    enabled = !busy && !noPassword,
                    isError = prompt.wrongPassword,
                    visualTransformation = if (shown) VisualTransformation.None else PasswordVisualTransformation(),
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password, autoCorrectEnabled = false),
                    trailingIcon = {
                        TextButton(onClick = { shown = !shown }, enabled = !busy && !noPassword) {
                            Text(
                                stringResource(
                                    if (shown) R.string.smime_password_hide else R.string.smime_password_show,
                                ),
                            )
                        }
                    },
                    modifier = Modifier.fillMaxWidth().testTag(SMIME_PASSWORD_FIELD_TAG),
                )
                Row(
                    Modifier
                        .fillMaxWidth()
                        .heightIn(min = 48.dp)
                        .toggleable(
                            value = noPassword,
                            enabled = !busy,
                            role = Role.Checkbox,
                            onValueChange = {
                                noPassword = it
                                if (it) password = ""
                            },
                        ).testTag(SMIME_NO_PASSWORD_TAG),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Checkbox(checked = noPassword, onCheckedChange = null, enabled = !busy)
                    Text(stringResource(R.string.smime_no_password))
                }
                if (busy) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                        modifier = Modifier.semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite },
                    ) {
                        CircularProgressIndicator(Modifier.size(24.dp))
                        Text(stringResource(R.string.smime_importing))
                    }
                }
            }
        },
        confirmButton = {
            TextButton(
                onClick = { onImport(if (noPassword) "" else password) },
                enabled = canImport,
                modifier = Modifier.testTag(SMIME_IMPORT_BUTTON_TAG),
            ) { Text(stringResource(R.string.smime_import_button)) }
        },
        dismissButton = {
            TextButton(onClick = onCancel, enabled = !busy) { Text(stringResource(R.string.smime_cancel)) }
        },
    )
}
