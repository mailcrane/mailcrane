package app.mailcrane.ui.message

import android.app.Application
import android.content.pm.PackageManager
import android.webkit.WebView
import androidx.test.core.app.ApplicationProvider
import org.junit.Assert.assertFalse
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** #617: the message web view never asks Google's Safe Browsing about a message's links or images. */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class SafeBrowsingTest {
    @Test
    fun lockDownTurnsSafeBrowsingOff() {
        val view = WebView(ApplicationProvider.getApplicationContext())
        lockDown(view, allowRemote = true)
        assertFalse(view.settings.safeBrowsingEnabled)
    }

    @Test
    fun theManifestTurnsItOffForEveryWebView() {
        val context = ApplicationProvider.getApplicationContext<Application>()
        val info = context.packageManager.getApplicationInfo(context.packageName, PackageManager.GET_META_DATA)
        assertFalse(info.metaData.getBoolean("android.webkit.WebView.EnableSafeBrowsing", true))
    }
}
