package app.mailcrane.ui.theme

import android.app.Application
import android.content.Context
import android.view.ContextThemeWrapper
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.settings.ThemeMode
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The launch window follows the theme, and the in-app choice is mirrored to the system once (#1178). */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class LaunchThemeMirrorTest {
    private class Fake {
        var last: Int? = null
        val calls = mutableListOf<Int>()
        var fail = false

        /** False models API below 31, where nothing is applied. */
        var supported = true
        val mirror =
            LaunchThemeMirror(
                lastMirrored = { last },
                storeMirrored = { last = it },
                applyNightMode = {
                    if (fail) throw SecurityException("odd OEM")
                    if (supported) calls += it
                    supported
                },
            )
    }

    @Test
    fun aModeNeverAppliedIsNotRecordedSoItIsMirroredAfterAnUpdate() {
        val fake = Fake()
        fake.supported = false
        fake.mirror.mirror(ThemeMode.DARK)
        assertEquals(null, fake.last)
        // The phone updates to Android 12+: the same choice now reaches the system.
        fake.supported = true
        fake.mirror.mirror(ThemeMode.DARK)
        assertEquals(listOf(2), fake.calls)
        assertEquals(2, fake.last)
    }

    @Test
    fun theDeviceIsLightByDefault() {
        assertEquals(false, LaunchThemeMirror.deviceIsDark())
    }

    @Test
    @Config(sdk = [35], qualifiers = "night", application = Application::class)
    fun theDeviceIsDarkAtNight() {
        // Reads the system's resources, which the app's own override (setApplicationNightMode) doesn't change.
        assertEquals(true, LaunchThemeMirror.deviceIsDark())
    }

    @Test
    fun theModesMapToTheDocumentedPlatformValues() {
        // UiModeManager's documented values: MODE_NIGHT_AUTO 0, MODE_NIGHT_NO 1, MODE_NIGHT_YES 2.
        assertEquals(0, LaunchThemeMirror.nightModeFor(ThemeMode.SYSTEM))
        assertEquals(1, LaunchThemeMirror.nightModeFor(ThemeMode.LIGHT))
        assertEquals(2, LaunchThemeMirror.nightModeFor(ThemeMode.DARK))
    }

    @Test
    fun theSameModeTwiceIsOneCall() {
        val fake = Fake()
        fake.mirror.mirror(ThemeMode.LIGHT)
        fake.mirror.mirror(ThemeMode.LIGHT)
        assertEquals(listOf(1), fake.calls)
    }

    @Test
    fun aChangedModeIsMirroredAgain() {
        val fake = Fake()
        fake.mirror.mirror(ThemeMode.LIGHT)
        fake.mirror.mirror(ThemeMode.DARK)
        fake.mirror.mirror(ThemeMode.SYSTEM)
        assertEquals(listOf(1, 2, 0), fake.calls)
    }

    @Test
    fun aFailingSystemCallIsSwallowedAndRetriedLater() {
        val fake = Fake()
        fake.fail = true
        fake.mirror.mirror(ThemeMode.DARK)
        assertEquals(null, fake.last)
        fake.fail = false
        fake.mirror.mirror(ThemeMode.DARK)
        assertEquals(listOf(2), fake.calls)
    }

    private fun launchBackground(): Int {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val themed = ContextThemeWrapper(context, R.style.Theme_Mailcrane_Launch)
        val attrs = themed.obtainStyledAttributes(intArrayOf(android.R.attr.windowBackground))
        try {
            return attrs.getColor(0, 0)
        } finally {
            attrs.recycle()
        }
    }

    @Test
    fun theLaunchWindowIsWhiteByDefault() {
        assertEquals(0xFFFFFFFF.toInt(), launchBackground())
    }

    @Test
    @Config(sdk = [35], qualifiers = "night", application = Application::class)
    fun theLaunchWindowIsTheBrandDarkAtNight() {
        assertEquals(0xFF0F1424.toInt(), launchBackground())
    }

    @Test
    @Config(sdk = [26], application = Application::class)
    fun theLaunchWindowIsWhiteOnApi26() {
        assertEquals(0xFFFFFFFF.toInt(), launchBackground())
    }
}
