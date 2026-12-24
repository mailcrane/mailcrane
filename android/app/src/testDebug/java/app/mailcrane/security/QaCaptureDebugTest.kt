package app.mailcrane.security

import android.app.Application
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import kotlinx.coroutines.flow.MutableStateFlow
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowBuild
import java.io.File
import java.nio.file.Files

/**
 * The debug build's QA capture switch (#2886): the flag file lifts FLAG_SECURE for the screens' requests on an
 * emulator, never on a phone, and never for the app lock.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class QaCaptureDebugTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val requests = SecureWindowRequests()
    private val lock = MutableStateFlow(false)

    private val emulator = "generic_x86_64/sdk_gphone64_x86_64/emu64xa:15/AE3A/1:userdebug/dev-keys"
    private val phone = "google/husky/husky:15/AP4A/1:user/release-keys"

    private fun flagFile() = File(compose.activity.filesDir, "qa-capture")

    private fun secure(): Boolean {
        compose.waitForIdle()
        return compose.activity.window.attributes.flags and WindowManager.LayoutParams.FLAG_SECURE != 0
    }

    /** Binds the window as MainActivity does, with a request open, after the flag file and device are set. */
    private fun bindWithRequestOpen(
        fingerprint: String,
        flag: Boolean,
    ) {
        ShadowBuild.setFingerprint(fingerprint)
        flagFile().delete()
        if (flag) flagFile().writeText("")
        compose.runOnUiThread {
            compose.activity.keepWindowSecure(lock, requests)
            requests.request()
        }
    }

    @Test
    fun noFlagFileKeepsTheRequestSecureEvenOnAnEmulator() {
        bindWithRequestOpen(emulator, flag = false)
        assertTrue(secure())
    }

    @Test
    fun theFlagFileOnAnEmulatorLiftsTheRequestsSecureFlag() {
        bindWithRequestOpen(emulator, flag = true)
        assertFalse(secure())
    }

    @Test
    fun theFlagFileOnARealDeviceChangesNothing() {
        bindWithRequestOpen(phone, flag = true)
        assertTrue(secure())
    }

    @Test
    fun theAppLockStaysSecureWithTheSwitchOn() {
        ShadowBuild.setFingerprint(emulator)
        flagFile().writeText("")
        compose.runOnUiThread {
            compose.activity.keepWindowSecure(lock, requests)
            requests.request()
        }
        assertFalse(secure())
        lock.value = true
        assertTrue("the lock wins over the switch", secure())
        lock.value = false
        assertFalse(secure())
    }

    @Test
    fun theEmulatorCheckReadsTheFingerprintAndTheHardware() {
        assertTrue(QaCapture.isEmulator("generic_x86/sdk", "x"))
        assertTrue(QaCapture.isEmulator("google/husky", "ranchu"))
        assertTrue(QaCapture.isEmulator("google/husky", "goldfish"))
        assertFalse(QaCapture.isEmulator("google/husky/husky", "husky"))
        assertFalse(QaCapture.isEmulator(null, null))
    }

    @Test
    fun aMissingOrUnreadableFlagIsOff() {
        val dir = Files.createTempDirectory("qa-capture").toFile()
        try {
            assertFalse(QaCapture.allowed(File(dir, "qa-capture"), emulator, "ranchu"))
            // A folder where the file should be is not a flag.
            File(dir, "qa-capture").mkdir()
            assertFalse(QaCapture.allowed(File(dir, "qa-capture"), emulator, "ranchu"))
        } finally {
            dir.deleteRecursively()
        }
    }
}
