package app.mailcrane.security

import android.content.Context
import android.os.Build
import java.io.File

/**
 * The debug build's QA switch (#2886): lets the emulator screenshot and read the password screens that
 * [keepWindowSecure] otherwise blocks with FLAG_SECURE. On only when the file `qa-capture` is in the app's
 * private files folder (`scripts/fleet/emu.ps1 capture on` writes it through `run-as`) and the device is an
 * emulator. The app lock is never lowered by it. The release build has a constant `false` instead (the release
 * source set), and `cargo xtask ci --only android-release` fails if its dex names the flag file.
 */
object QaCapture {
    /** The flag file's name; also what the release dex scan looks for. */
    private const val FLAG = "qa-capture"

    /** Read once, when the window is bound (a cold start): a flag made later waits for the next one. */
    fun allowed(context: Context): Boolean =
        try {
            allowed(File(context.filesDir, FLAG), Build.FINGERPRINT, Build.HARDWARE)
        } catch (_: Exception) {
            false
        }

    internal fun allowed(
        flag: File,
        fingerprint: String?,
        hardware: String?,
    ): Boolean = isEmulator(fingerprint, hardware) && flag.isFile

    internal fun isEmulator(
        fingerprint: String?,
        hardware: String?,
    ): Boolean = fingerprint.orEmpty().startsWith("generic") || hardware == "ranchu" || hardware == "goldfish"
}
