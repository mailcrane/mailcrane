package app.mailcrane.ui.message

import android.net.Uri
import androidx.activity.compose.LocalActivityResultRegistryOwner
import androidx.activity.result.ActivityResultLauncher
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.lifecycle.SavedStateHandle
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import app.mailcrane.core.AttachmentInfo
import app.mailcrane.core.sanitizeFilename
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** An attachment waiting for the save-as picker's answer, and in a conversation its card's message (#1871). */
internal data class PendingSave(
    val messageId: Long,
    val attachment: AttachmentInfo,
)

/** [pending] as saved state can hold it (#1871): an [AttachmentInfo] isn't Parcelable, so its fields go in a list. */
internal fun savedPendingSave(pending: PendingSave): ArrayList<Any> =
    arrayListOf(
        pending.messageId,
        pending.attachment.name,
        pending.attachment.mimeType,
        pending.attachment.size.toLong(),
        pending.attachment.partId,
    )

/** The save [savedPendingSave] kept in [saved]; anything else restores as no save waiting. */
internal fun pendingSaveOf(saved: Any?): PendingSave? {
    val l = saved as? List<*>
    val messageId = l?.getOrNull(0) as? Long
    val name = l?.getOrNull(1) as? String
    val mimeType = l?.getOrNull(2) as? String
    val size = l?.getOrNull(3) as? Long
    val partId = l?.getOrNull(4) as? String
    return if (messageId == null || name == null || mimeType == null || size == null || partId == null) {
        null
    } else {
        PendingSave(messageId, AttachmentInfo(name = name, mimeType = mimeType, size = size.toULong(), partId = partId))
    }
}

/**
 * The save waiting for the picker's answer, kept in a view model's [saved] state under [key] (#1871 review). Not in
 * the composition: a phone rotated across the 600 dp switch composes the reader and the conversation in another
 * place (one pane, or `MailPanes`' row), where remembered and saveable state start afresh. Saved, so it outlives the
 * process too. [key] also names the picker's launcher, so it must be unique in the activity: a view model's own key.
 */
internal class WaitingSave(
    private val saved: SavedStateHandle,
    val key: String,
) {
    var pending: PendingSave?
        get() = pendingSaveOf(saved[key])
        set(value) {
            saved[key] = value?.let(::savedPendingSave)
        }

    /**
     * The compositions registered under [key] now. Two can overlap for a moment (a transition, or a move without a
     * recreate), and the registry holds one registration per key: only the last to leave unregisters it, or the
     * one still composed would launch an unregistered picker.
     */
    private var registrations = 0

    internal fun registered() {
        registrations++
    }

    /** True when the last registration left, so the key is unregistered. */
    internal fun left(): Boolean = --registrations <= 0
}

/** Removes the picked document [target] if nothing was written into it (#1871 review), however the screen goes. */
internal fun ViewModel.removeDocument(target: SaveTarget) {
    viewModelScope.launch { withContext(NonCancellable) { target.remove() } }
}

/**
 * The save-as picker (#1871): [onPicked] gets the save the picker was launched for and the picked document. Both the
 * waiting save and the launcher's key are the view model's [waiting], so neither depends on where this is composed:
 * a recreate while the picker is open (a rotation across the layout switch, a theme change, a process death) still
 * hands the result over. A picked document with no save waiting goes to [onUnclaimed], to be removed rather than
 * left empty. A Save as while one is waiting is ignored, so a quick second tap can't take the first one's place.
 */
@Composable
internal fun rememberSaveAs(
    waiting: WaitingSave,
    onUnclaimed: (Uri) -> Unit,
    // The name the picker suggests, cleaned by the core as before (a parameter so a JVM test needs no core).
    suggestedName: (AttachmentInfo) -> String = { sanitizeFilename(it.name.ifBlank { "attachment" }) },
    onPicked: (PendingSave, Uri) -> Unit,
): (PendingSave) -> Unit {
    val registry =
        checkNotNull(LocalActivityResultRegistryOwner.current) { "Save as needs an ActivityResultRegistryOwner" }
            .activityResultRegistry
    val picked by rememberUpdatedState(onPicked)
    val unclaimed by rememberUpdatedState(onUnclaimed)
    val name by rememberUpdatedState(suggestedName)
    val launcher = remember(registry, waiting) { mutableStateOf<ActivityResultLauncher<String>?>(null) }
    // Registered under the waiting save's key, not a saveable one: the registry hands a result that came while
    // nothing was registered to the next registration of that key.
    DisposableEffect(registry, waiting) {
        val registered =
            registry.register(waiting.key, ActivityResultContracts.CreateDocument("application/octet-stream")) { uri ->
                val pending = waiting.pending
                waiting.pending = null
                when {
                    uri == null -> Unit
                    pending == null -> unclaimed(uri)
                    else -> picked(pending, uri)
                }
            }
        launcher.value = registered
        waiting.registered()
        onDispose {
            launcher.value = null
            if (waiting.left()) registered.unregister()
        }
    }
    return remember(waiting, launcher) {
        { pending ->
            val l = launcher.value
            if (l != null && waiting.pending == null) {
                waiting.pending = pending
                try {
                    l.launch(name(pending.attachment))
                } catch (e: RuntimeException) {
                    // Never launched, so no answer will clear it.
                    waiting.pending = null
                    throw e
                }
            }
        }
    }
}
