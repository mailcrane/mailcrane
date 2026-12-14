package app.mailcrane.security

import android.app.Application
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import app.mailcrane.settings.IMAP_DETAILS
import app.mailcrane.settings.ServerEditState
import app.mailcrane.settings.ServerSettingsView
import app.mailcrane.ui.account.EmailStepContent
import app.mailcrane.ui.account.ManualFormContent
import app.mailcrane.ui.account.ManualSetupActions
import app.mailcrane.ui.account.ManualSetupUiState
import app.mailcrane.ui.account.SetupStep
import app.mailcrane.ui.account.UpdatePasswordContent
import app.mailcrane.ui.theme.MailcraneTheme
import kotlinx.coroutines.flow.MutableStateFlow
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowDialog

/**
 * A password field keeps the window secure while it is shown, whatever the app lock says, and the window goes back
 * to the lock's setting once it leaves (#2316).
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class SecureWindowTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    // Each test has its own, so one test's open request can't leak into the next.
    private val requests = SecureWindowRequests()
    private val lock = MutableStateFlow(false)

    private fun secure(): Boolean {
        compose.waitForIdle()
        val flags = compose.activity.window.attributes.flags
        return flags and WindowManager.LayoutParams.FLAG_SECURE != 0
    }

    /** Shows [field] until the test hides it, with the window bound as MainActivity binds it. */
    private fun showThenHide(field: @Composable () -> Unit) {
        compose.runOnUiThread { compose.activity.keepWindowSecure(lock, requests) }
        var shown by mutableStateOf(true)
        compose.setContent {
            MailcraneTheme {
                if (shown) {
                    CompositionLocalProvider(
                        LocalSecureWindowRequests provides requests,
                    ) { field() }
                }
            }
        }
        assertTrue("secure while the password field is shown", secure())
        shown = false
        assertFalse("back to the app lock's setting (off) once it leaves", secure())
    }

    @Test
    fun manualSetupPasswordKeepsTheWindowSecure() =
        showThenHide {
            ManualFormContent(
                ManualSetupUiState(step = SetupStep.MANUAL, password = "hunter2", passwordVisible = true),
                ManualSetupActions(),
            )
        }

    @Test
    fun autoSetupPasswordKeepsTheWindowSecure() =
        showThenHide {
            EmailStepContent(
                ManualSetupUiState(email = "ana@example.org", password = "hunter2", passwordVisible = true),
                ManualSetupActions(),
            )
        }

    @Test
    fun serverSettingsPasswordKeepsTheWindowSecure() =
        showThenHide {
            ServerSettingsView(
                details = IMAP_DETAILS,
                failed = false,
                onBack = {},
                edit = ServerEditState(original = IMAP_DETAILS, editing = true, password = "hunter2"),
            )
        }

    @Test
    fun updatePasswordKeepsTheWindowSecure() =
        showThenHide {
            UpdatePasswordContent(
                username = "ann@example.org",
                server = "imap.example.org",
                checking = false,
                error = null,
                onSave = {},
                onDismiss = {},
            )
        }

    @Test
    fun updatePasswordDialogsOwnWindowIsSecure() {
        compose.setContent {
            MailcraneTheme {
                UpdatePasswordContent(
                    username = "ann@example.org",
                    server = null,
                    checking = false,
                    error = null,
                    onSave = {},
                    onDismiss = {},
                )
            }
        }
        compose.waitForIdle()
        val dialog = ShadowDialog.getLatestDialog()
        assertNotNull("the dialog is shown", dialog)
        val flags = dialog.window!!.attributes.flags
        assertTrue("the dialog's window shows the password too", flags and WindowManager.LayoutParams.FLAG_SECURE != 0)
    }

    @Test
    fun theFlagIsSetAsTheRequestOpensNotAFrameLater() {
        compose.runOnUiThread {
            compose.activity.keepWindowSecure(lock, requests)
            val close = requests.request()
            val flags = compose.activity.window.attributes.flags
            assertTrue("set before anything else runs", flags and WindowManager.LayoutParams.FLAG_SECURE != 0)
            close()
            val after = compose.activity.window.attributes.flags
            assertFalse(after and WindowManager.LayoutParams.FLAG_SECURE != 0)
        }
    }

    @Test
    fun withTheAppLockOnTheWindowStaysSecureAfterTheFieldLeaves() {
        lock.value = true
        compose.runOnUiThread { compose.activity.keepWindowSecure(lock, requests) }
        var shown by mutableStateOf(true)
        compose.setContent {
            CompositionLocalProvider(LocalSecureWindowRequests provides requests) {
                if (shown) SecureWindowWhileShown()
            }
        }
        assertTrue(secure())
        shown = false
        assertTrue("the app lock still wants it", secure())
        lock.value = false
        assertFalse(secure())
    }

    @Test
    fun aRequestClosesOnceHoweverOftenItIsClosed() {
        val first = requests.request()
        val second = requests.request()
        first()
        first()
        assertEquals(1, requests.count.value)
        second()
        assertEquals(0, requests.count.value)
    }
}
