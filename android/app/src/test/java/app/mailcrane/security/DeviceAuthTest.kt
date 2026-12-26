package app.mailcrane.security

import android.app.Application
import androidx.fragment.app.FragmentActivity
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowLooper

/**
 * [DeviceAuth.showing] reads androidx.biometric's own prompt fragment, which isn't public API (#2777 review): this
 * pins the tag it looks for, and that the fragment is there as soon as [DeviceAuth.prompt] returns. A library update
 * that changes either fails here, rather than quietly letting two prompts share one answer.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class DeviceAuthTest {
    @Test
    fun aPromptIsShowingAsSoonAsItIsAsked() {
        val activity = Robolectric.buildActivity(FragmentActivity::class.java).setup().get()
        assertFalse(DeviceAuth.showing(activity))

        DeviceAuth.prompt(activity, "Unlock") { }

        // No looper turn: the next card's check runs straight after, on the same main-thread pass.
        assertTrue(DeviceAuth.showing(activity))
        ShadowLooper.idleMainLooper()
        assertTrue(DeviceAuth.showing(activity))
    }

    @Test
    fun aCancelledPromptIsNotShowingEvenWhileTheLibraryKeepsItsFragment() {
        // #2777 review: the library may keep its fragment after a prompt that ended with no answer (it does while it
        // confirms the device credential), and that must not turn every later Unlock into a cancel.
        val activity = Robolectric.buildActivity(FragmentActivity::class.java).setup().get()
        val prompt = DeviceAuth.prompt(activity, "Unlock") { }

        DeviceAuth.cancel(prompt)

        assertNotNull(activity.supportFragmentManager.findFragmentByTag("androidx.biometric.BiometricFragment"))
        assertFalse(DeviceAuth.showing(activity))
        ShadowLooper.idleMainLooper()
        assertFalse(DeviceAuth.showing(activity))
        // The next prompt is up again.
        DeviceAuth.prompt(activity, "Unlock") { }
        assertTrue(DeviceAuth.showing(activity))
    }
}
