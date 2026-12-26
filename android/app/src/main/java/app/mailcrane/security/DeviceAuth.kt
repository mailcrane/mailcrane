package app.mailcrane.security

import android.content.Context
import android.os.Build
import android.os.SystemClock
import androidx.biometric.BiometricManager
import androidx.biometric.BiometricManager.Authenticators.BIOMETRIC_STRONG
import androidx.biometric.BiometricManager.Authenticators.BIOMETRIC_WEAK
import androidx.biometric.BiometricManager.Authenticators.DEVICE_CREDENTIAL
import androidx.biometric.BiometricPrompt
import androidx.core.content.ContextCompat
import androidx.fragment.app.FragmentActivity

/**
 * The system unlock prompt: fingerprint or face, with the device's own PIN, pattern or password as
 * the fallback. Mailcrane keeps no PIN of its own.
 */
object DeviceAuth {
    // Strong biometrics combined with the device credential needs Android 11 (API 30); before
    // that the system only allows weak biometrics alongside it.
    private val authenticators: Int =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            BIOMETRIC_STRONG or DEVICE_CREDENTIAL
        } else {
            BIOMETRIC_WEAK or DEVICE_CREDENTIAL
        }

    /** Whether this device has a screen lock (or enrolled biometrics) the app lock can use. */
    fun available(context: Context): Boolean =
        BiometricManager.from(context).canAuthenticate(authenticators) == BiometricManager.BIOMETRIC_SUCCESS

    /** The tag androidx.biometric adds its prompt's fragment under (1.1.0's `BiometricPrompt.BIOMETRIC_FRAGMENT_TAG`). */
    private const val PROMPT_TAG = "androidx.biometric.BiometricFragment"

    // The prompt shown last, until its answer comes (#2777 review). The library's fragment alone can't say: it keeps
    // it after a prompt that ended while it confirmed the device credential. Here, not in the activity: a rotation
    // keeps the prompt and this with it.
    @Volatile
    private var up: ShownPrompt? = null

    /**
     * Whether a prompt is up in [activity] (#2777 review). The library keeps one answer callback per activity, so a
     * second prompt would take the first one's answer: a screen asks this before it shows its own. See [promptUp]; and
     * only while the library's fragment is there: it adds it before [prompt] returns and removes it once it closes.
     */
    fun showing(activity: FragmentActivity): Boolean =
        promptUp(up, SystemClock.elapsedRealtime(), activity.hasWindowFocus()) &&
            activity.supportFragmentManager.findFragmentByTag(PROMPT_TAG)?.let { it.isAdded && !it.isRemoving } == true

    /**
     * Shows the prompt. [onResult] gets true after a successful unlock, false if it was cancelled or
     * failed for good (a single wrong fingerprint just lets the user try again). Returns the prompt, for [cancel].
     */
    fun prompt(
        activity: FragmentActivity,
        title: String,
        onResult: (Boolean) -> Unit,
    ): Prompt {
        val info =
            BiometricPrompt.PromptInfo
                .Builder()
                .setTitle(title)
                .setAllowedAuthenticators(authenticators)
                .build()
        up = ShownPrompt(SystemClock.elapsedRealtime())
        return listen(activity, onResult).also { it.library.authenticate(info) }
    }

    /**
     * Cancels [prompt], one that closed with no answer reaching the app (#2777 QA), so the library can close its own
     * state too. Its answer, the library's cancel or a success that crossed it, may still come: [showing] stays true
     * for [PROMPT_CANCEL_GRACE_MS], so a new prompt doesn't take it. Only [prompt] counts as cancelled, not one
     * shown since (#2777 review).
     */
    fun cancel(prompt: Prompt) {
        val shown = prompt.shown
        shown?.cancelledAt = SystemClock.elapsedRealtime()
        // The library keeps one prompt per activity: once a newer one showed, or this one's answer came, cancelling
        // would close the newer one (#2777 review).
        if (shown == null || up === shown) prompt.library.cancelAuthentication()
    }

    /**
     * Hands the answer of a prompt shown before [activity] was re-created (a rotation) to [onResult] (#2764): the
     * prompt outlives the old activity, its callback doesn't, so the new one registers its own.
     */
    fun listen(
        activity: FragmentActivity,
        onResult: (Boolean) -> Unit,
    ): Prompt {
        val shown = up
        val answer = { ok: Boolean ->
            // This prompt's answer ends it; not a newer one's, shown since.
            if (shown != null && up === shown) up = null
            onResult(ok)
        }
        val callback =
            object : BiometricPrompt.AuthenticationCallback() {
                override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) = answer(true)

                override fun onAuthenticationError(
                    errorCode: Int,
                    errString: CharSequence,
                ) = answer(false)
            }
        return Prompt(BiometricPrompt(activity, ContextCompat.getMainExecutor(activity), callback), shown)
    }

    /** A prompt [prompt] showed or [listen] listens to: the [library]'s, and the [shown] prompt it answers for. */
    class Prompt internal constructor(
        internal val library: BiometricPrompt,
        internal val shown: ShownPrompt?,
    )
}

/** A prompt [DeviceAuth] showed, at [since] (elapsed realtime); [cancelledAt] once the app cancelled it, else -1. */
internal class ShownPrompt(
    val since: Long,
) {
    @Volatile
    var cancelledAt: Long = -1
}

/** How long a prompt may take to show, as [promptUp] counts it (#2777 review). */
internal const val PROMPT_SHOWS_WITHIN_MS = 5_000L

/** How long a cancelled prompt's own answer may take to come back (#2777 review). */
internal const val PROMPT_CANCEL_GRACE_MS = 1_000L

/**
 * Whether [shown] is still up at [now] (#2777 review), for a window that has the focus ([windowFocused]) or not.
 * Until its answer comes [DeviceAuth] keeps it, but a prompt that ended with no answer must not count for good, or
 * every later Unlock would say a prompt is up. So it counts while it may still be showing up (the first
 * [PROMPT_SHOWS_WITHIN_MS]) and then only while the window has lost its focus to it; once cancelled, for
 * [PROMPT_CANCEL_GRACE_MS], so its late answer can't land on a new prompt's callback.
 */
internal fun promptUp(
    shown: ShownPrompt?,
    now: Long,
    windowFocused: Boolean,
): Boolean {
    if (shown == null) return false
    val cancelledAt = shown.cancelledAt
    if (cancelledAt >= 0) return now - cancelledAt < PROMPT_CANCEL_GRACE_MS
    return now - shown.since < PROMPT_SHOWS_WITHIN_MS || !windowFocused
}
