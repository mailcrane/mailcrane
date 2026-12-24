package app.mailcrane.security

import android.content.Context
import java.io.File

/**
 * The debug build's QA switch (#2886): lets the emulator screenshot and read the password screens that
 * [keepWindowSecure] otherwise blocks with FLAG_SECURE. On only when the file `qa-capture` is in the app's
 * private files folder (`scripts/fleet/emu.ps1 capture on` writes it through `run-as`) and the device is an
 * emulator. The app lock is never lowered by it. The release build has a constant `false` instead (the release
 * source set), and `cargo xtask ci --only android-release` fails if its dex names the flag file.
 *
 * It lifts only [SecureWindowRequests]'s window flag. The password dialogs (SignInAgain, PgpKeys, SmimeImport) set
 * their own `SecureFlagPolicy.SecureOn` window and stay secure with the switch on, by design. The password
 * fields of the setup and server-settings screens are in the activity window, so the switch does lift them, by decision of the lead (emulator, dev-mail test accounts, masked text).
 */
object QaCapture {
    /** The flag file's name; also what the release dex scan looks for. */
    private const val FLAG = "qa-capture"

    /** Read once, when the window is bound (a cold start): a flag made later waits for the next one. */
    fun allowed(context: Context): Boolean =
        try {
            allowed(File(context.filesDir, FLAG), properties("ro.kernel.qemu"), properties("ro.boot.qemu"))
        } catch (_: Exception) {
            false
        }

    internal fun allowed(
        flag: File,
        kernelQemu: String?,
        bootQemu: String?,
    ): Boolean = isEmulator(kernelQemu, bootQemu) && flag.isFile

    /** The same test as emu.ps1's: ro.kernel.qemu or ro.boot.qemu is exactly `1`. */
    internal fun isEmulator(
        kernelQemu: String?,
        bootQemu: String?,
    ): Boolean = kernelQemu == "1" || bootQemu == "1"

    /** Where the properties come from; tests swap it, since Robolectric has no emulator properties. */
    internal var properties: (String) -> String? = ::property

    /** A system property through the hidden `SystemProperties`; a failure reads as unset, so the switch stays off. */
    internal fun property(name: String): String? =
        try {
            Class.forName("android.os.SystemProperties")
                .getMethod("get", String::class.java)
                .invoke(null, name) as? String
        } catch (_: Exception) {
            null
        }
}
