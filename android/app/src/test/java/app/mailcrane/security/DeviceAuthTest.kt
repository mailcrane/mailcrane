package app.mailcrane.security

import android.app.Application
import android.os.SystemClock
import androidx.fragment.app.FragmentActivity
import org.junit.Assert.assertEquals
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
    fun aCancelledPromptStaysShowingOnlyUntilItsOwnAnswerHadTimeToCome() {
        // #2777 review: the library may keep its fragment after a prompt that ended with no answer (it does while it
        // confirms the device credential), and that must not turn every later Unlock into a cancel; but the cancel's
        // own answer must not land on the next prompt's callback either.
        val activity = Robolectric.buildActivity(FragmentActivity::class.java).setup().get()
        val prompt = DeviceAuth.prompt(activity, "Unlock") { }

        DeviceAuth.cancel(prompt)

        // Its answer hasn't come yet (no looper turn).
        assertNotNull(activity.supportFragmentManager.findFragmentByTag("androidx.biometric.BiometricFragment"))
        assertTrue(DeviceAuth.showing(activity))
        ShadowLooper.idleMainLooper()
        SystemClock.sleep(PROMPT_CANCEL_GRACE_MS)
        assertFalse(DeviceAuth.showing(activity))
        // The next prompt is up again.
        DeviceAuth.prompt(activity, "Unlock") { }
        assertTrue(DeviceAuth.showing(activity))
    }

    @Test
    fun cancellingAnOlderPromptLeavesTheOneShownSince() {
        // #2777 review: two cards in split screen; the first card's stand-in cancel comes after the second showed.
        val activity = Robolectric.buildActivity(FragmentActivity::class.java).setup().get()
        val older = DeviceAuth.prompt(activity, "Unlock") { }
        val newer = DeviceAuth.prompt(activity, "Unlock") { }
        DeviceAuth.cancel(older)
        ShadowLooper.idleMainLooper()
        // The library keeps one prompt per activity: the older one's cancel must not reach it.
        assertNotNull(activity.supportFragmentManager.findFragmentByTag("androidx.biometric.BiometricFragment"))
        SystemClock.sleep(PROMPT_CANCEL_GRACE_MS)
        assertTrue("the newer one is still up", promptUp(newer.shown, SystemClock.elapsedRealtime(), false))
        assertEquals(-1L, newer.shown?.cancelledAt)
    }

    @Test
    fun aPromptCountsAsUpWhileItMayStillShowAndThenOnlyWhileItHasTheFocus() {
        // #2777 review: one that ended with no answer, or one another screen never cancels, isn't up for good.
        val shown = ShownPrompt(since = 1_000)
        assertFalse(promptUp(null, 1_000, windowFocused = false))
        assertTrue(promptUp(shown, 1_000 + PROMPT_SHOWS_WITHIN_MS - 1, windowFocused = true))
        assertFalse(promptUp(shown, 1_000 + PROMPT_SHOWS_WITHIN_MS, windowFocused = true))
        assertTrue(promptUp(shown, 1_000 + PROMPT_SHOWS_WITHIN_MS * 10, windowFocused = false))
    }

    @Test
    fun aCancelledPromptCountsAsUpOnlyForTheGrace() {
        val shown = ShownPrompt(since = 1_000).apply { cancelledAt = 2_000 }
        assertTrue(promptUp(shown, 2_000 + PROMPT_CANCEL_GRACE_MS - 1, windowFocused = false))
        assertFalse(promptUp(shown, 2_000 + PROMPT_CANCEL_GRACE_MS, windowFocused = false))
    }
}
