package app.mailcrane.security

import android.content.Context
import android.os.Build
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

    // The prompt shown last, until its answer comes or [cancel] ends it (#2777 review). The library's fragment alone
    // can't say: it keeps it after a prompt that ended while it confirmed the device credential, so a stale one would
    // turn every later Unlock into a cancel. Here, not in the activity: a rotation keeps the prompt and this with it.
    @Volatile
    private var up: Any? = null

    /**
     * Whether a prompt is up in [activity] (#2777 review). The library keeps one answer callback per activity, so a
     * second prompt would take the first one's answer: a screen asks this before it shows its own. True from [prompt]
     * until its answer or [cancel], and only while the library's fragment is there: it adds it before [prompt] returns
     * and removes it once the prompt closes.
     */
    fun showing(activity: FragmentActivity): Boolean =
        up != null &&
            activity.supportFragmentManager.findFragmentByTag(PROMPT_TAG)?.let { it.isAdded && !it.isRemoving } == true

    /**
     * Shows the prompt. [onResult] gets true after a successful unlock, false if it was cancelled or
     * failed for good (a single wrong fingerprint just lets the user try again). Returns the prompt, for [cancel].
     */
    fun prompt(
        activity: FragmentActivity,
        title: String,
        onResult: (Boolean) -> Unit,
    ): BiometricPrompt {
        val info =
            BiometricPrompt.PromptInfo
                .Builder()
                .setTitle(title)
                .setAllowedAuthenticators(authenticators)
                .build()
        up = Any()
        return listen(activity, onResult).also { it.authenticate(info) }
    }

    /**
     * Ends [prompt], one that closed with no answer reaching the app (#2777 QA): [showing] is false from now on, and
     * the library is told to cancel it, so it can close its own state too. Its answer may still come after this.
     */
    fun cancel(prompt: BiometricPrompt) {
        up = null
        prompt.cancelAuthentication()
    }

    /**
     * Hands the answer of a prompt shown before [activity] was re-created (a rotation) to [onResult] (#2764): the
     * prompt outlives the old activity, its callback doesn't, so the new one registers its own.
     */
    fun listen(
        activity: FragmentActivity,
        onResult: (Boolean) -> Unit,
    ): BiometricPrompt {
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
        return BiometricPrompt(activity, ContextCompat.getMainExecutor(activity), callback)
    }
}
