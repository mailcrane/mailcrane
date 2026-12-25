package app.mailcrane.security

import android.app.Application
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import kotlinx.coroutines.flow.MutableStateFlow
import org.junit.After
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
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

    private val emulator = mapOf("ro.kernel.qemu" to "1")
    private val phone = mapOf("ro.kernel.qemu" to "0")

    @After
    fun restoreProperties() {
        QaCapture.properties = QaCapture::property
    }

    private fun flagFile() = File(compose.activity.filesDir, "qa-capture")

    private fun secure(): Boolean {
        compose.waitForIdle()
        return compose.activity.window.attributes.flags and WindowManager.LayoutParams.FLAG_SECURE != 0
    }

    /** Binds the window as MainActivity does, with a request open, after the flag file and device are set. */
    private fun bindWithRequestOpen(
        props: Map<String, String>,
        flag: Boolean,
    ) {
        QaCapture.properties = { props[it] }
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
        QaCapture.properties = { emulator[it] }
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
    fun theEmulatorCheckIsTheQemuPropertyOfEmuPs1() {
        assertTrue(QaCapture.isEmulator("1", null))
        assertTrue(QaCapture.isEmulator(null, "1"))
        assertFalse(QaCapture.isEmulator("0", "0"))
        assertFalse(QaCapture.isEmulator("", null))
        assertFalse(QaCapture.isEmulator(null, null))
        // A generic fingerprint or emulator hardware name is no longer enough.
        assertFalse(QaCapture.isEmulator("generic_x86/sdk", "ranchu"))
    }

    @Test
    fun theSecureDialogsKeepTheirOwnSecureWindowWhateverTheSwitchSays() {
        // The switch lifts only the activity window's request flag; these dialogs set SecureOn themselves.
        val root =
            generateSequence(File("").absoluteFile) { dir ->
                dir.parentFile
            }.first { dir ->
                File(dir, "app/src/main").isDirectory
            }
        listOf(
            "ui/account/SignInAgain.kt",
            "settings/PgpKeysScreen.kt",
            "settings/SmimeImport.kt",
        ).forEach { name ->
            val text = File(root, "app/src/main/java/app/mailcrane/$name").readText()
            assertTrue("$name keeps SecureOn", text.contains("SecureFlagPolicy.SecureOn"))
            assertFalse("$name must not follow the switch", text.contains("QaCapture"))
        }
    }

    @Test
    fun aMissingOrUnreadableFlagIsOff() {
        val dir = Files.createTempDirectory("qa-capture").toFile()
        try {
            assertFalse(QaCapture.allowed(File(dir, "qa-capture"), "1", null))
            // A folder where the file should be is not a flag.
            File(dir, "qa-capture").mkdir()
            assertFalse(QaCapture.allowed(File(dir, "qa-capture"), "1", null))
        } finally {
            dir.deleteRecursively()
        }
    }
}
