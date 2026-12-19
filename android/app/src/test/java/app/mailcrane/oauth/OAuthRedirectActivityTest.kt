package app.mailcrane.oauth

import android.app.Application
import android.content.Intent
import android.net.Uri
import app.mailcrane.MainActivity
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import java.util.concurrent.atomic.AtomicInteger

/** #376: after approving in the browser, the user lands back in the app, not in the browser tab. */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the app's own loads the native core, which unit tests don't have.
@Config(sdk = [35], application = Application::class)
class OAuthRedirectActivityTest {
    private val original = OAuthRedirectActivity.complete

    @After
    fun tearDown() {
        OAuthRedirectActivity.complete = original
        OAuthSignIn.resetForTest()
    }

    @Test
    fun theRedirectBringsTheAppBackAboveTheBrowserAndReportsTheSignIn() =
        runBlocking {
            OAuthRedirectActivity.complete = { "signin-9" }
            // The redirect is credited to the sign-in its state belongs to (#1150).
            val attempt = OAuthSignIn.begin(null, "xyz")
            val redirect = Uri.parse("app.mailcrane:/oauth2redirect?code=abc&state=xyz")
            val controller =
                Robolectric.buildActivity(OAuthRedirectActivity::class.java, Intent(Intent.ACTION_VIEW, redirect))
            val activity = controller.create().get()

            val started = shadowOf(activity).nextStartedActivity
            assertEquals(MainActivity::class.java.name, started.component?.className)
            val flags = Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP
            assertEquals(flags, started.flags and flags)
            assertTrue(activity.isFinishing)
            // #1150: held in pending (Returned first, then the final result), for the screen to take.
            val final = withTimeout(5_000) { OAuthSignIn.pending.first { it?.result is OAuthResult.SignedIn } }
            assertEquals(attempt, final?.attempt)
            assertEquals(OAuthResult.SignedIn("signin-9"), OAuthSignIn.take(attempt, null))
        }

    // #2504 review: a stray redirect with our state but no code is ignored, so the screen keeps
    // waiting and the real redirect after it is still reported to it.
    @Test
    fun aRedirectWithNoCodeLeavesTheSignInWaitingForTheRealOne() =
        runBlocking {
            val handedToCore = AtomicInteger()
            OAuthRedirectActivity.complete = {
                handedToCore.incrementAndGet()
                "signin-9"
            }
            val attempt = OAuthSignIn.begin(null, "xyz")
            val stray = Uri.parse("app.mailcrane:/oauth2redirect?state=xyz")
            val ignored =
                Robolectric
                    .buildActivity(OAuthRedirectActivity::class.java, Intent(Intent.ACTION_VIEW, stray))
                    .create()
                    .get()
            assertNull(shadowOf(ignored).nextStartedActivity)
            assertTrue(ignored.isFinishing)
            assertEquals(0, handedToCore.get())
            assertNull(OAuthSignIn.pending.value)

            val real = Uri.parse("app.mailcrane:/oauth2redirect?code=abc&state=xyz")
            Robolectric.buildActivity(OAuthRedirectActivity::class.java, Intent(Intent.ACTION_VIEW, real)).create()
            val final = withTimeout(5_000) { OAuthSignIn.pending.first { it?.result is OAuthResult.SignedIn } }
            assertEquals(attempt, final?.attempt)
            assertEquals(1, handedToCore.get())
        }

    @Test
    fun anythingElseStartsNothing() {
        val other = Uri.parse("https://example.org/oauth2redirect?code=abc")
        val activity =
            Robolectric
                .buildActivity(OAuthRedirectActivity::class.java, Intent(Intent.ACTION_VIEW, other))
                .create()
                .get()
        assertNull(shadowOf(activity).nextStartedActivity)
        assertTrue(activity.isFinishing)
    }
}
