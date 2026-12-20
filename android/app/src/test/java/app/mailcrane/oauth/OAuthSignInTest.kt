package app.mailcrane.oauth

import android.app.Activity
import android.app.Application
import android.content.Intent
import android.net.Uri
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
// A plain Application: the app's own loads the native core, which unit tests don't have.
@Config(sdk = [35], application = Application::class)
class OAuthSignInTest {
    @org.junit.After
    fun resetOAuth() =
        app.mailcrane.oauth.OAuthSignIn
            .resetForTest()

    @Test
    fun onlyOurRedirectIsAccepted() {
        assertTrue(OAuthSignIn.isRedirect(Uri.parse("app.mailcrane:/oauth2redirect?code=a&state=b")))
        assertFalse(OAuthSignIn.isRedirect(Uri.parse("app.mailcrane:/other?code=a")))
        assertFalse(OAuthSignIn.isRedirect(Uri.parse("https://example.org/oauth2redirect?code=a")))
        assertFalse(OAuthSignIn.isRedirect(null))
    }

    // #2505: our redirect has no authority, so one naming a host, a port or
    // userinfo isn't ours; an empty authority names none and still is.
    @Test
    fun aRedirectWithAnAuthorityIsRefused() {
        assertFalse(OAuthSignIn.isRedirect(Uri.parse("app.mailcrane://evil/oauth2redirect?code=a&state=b")))
        assertFalse(OAuthSignIn.isRedirect(Uri.parse("app.mailcrane://x@/oauth2redirect?code=a&state=b")))
        assertFalse(OAuthSignIn.isRedirect(Uri.parse("app.mailcrane://:443/oauth2redirect?code=a&state=b")))
        // #2537 review: Android reads these as no host, port or userinfo; the core refuses them.
        assertFalse(OAuthSignIn.isRedirect(Uri.parse("app.mailcrane://@/oauth2redirect?code=a&state=b")))
        assertFalse(OAuthSignIn.isRedirect(Uri.parse("app.mailcrane://:/oauth2redirect?code=a&state=b")))
        assertFalse(OAuthSignIn.isRedirect(Uri.parse("app.mailcrane://:abc/oauth2redirect?code=a&state=b")))
        assertTrue(OAuthSignIn.isRedirect(Uri.parse("app.mailcrane:///oauth2redirect?code=a&state=b")))
        // The path as written, as the core reads it.
        assertFalse(OAuthSignIn.isRedirect(Uri.parse("app.mailcrane:/%6Fauth2redirect?code=a&state=b")))
    }

    // #2504 review: a redirect with neither a code nor an error answers nothing.
    @Test
    fun onlyARedirectWithACodeOrAnErrorAnswersTheSignIn() {
        assertTrue(OAuthSignIn.answersSignIn(Uri.parse("app.mailcrane:/oauth2redirect?code=a&state=b")))
        assertTrue(OAuthSignIn.answersSignIn(Uri.parse("app.mailcrane:/oauth2redirect?error=access_denied&state=b")))
        assertFalse(OAuthSignIn.answersSignIn(Uri.parse("app.mailcrane:/oauth2redirect?state=b")))
        assertFalse(OAuthSignIn.answersSignIn(Uri.parse("app.mailcrane:/oauth2redirect?code=&state=b")))
        assertFalse(OAuthSignIn.answersSignIn(null))
    }

    // #2559: a lone surrogate anywhere makes a redirect answer nothing; a pair is fine.
    @Test
    fun onlyWellFormedUtf16AnswersTheSignIn() {
        assertFalse(OAuthSignIn.answersSignIn(Uri.parse("app.mailcrane:/oauth2redirect?code=\uD800&state=b")))
        assertFalse(OAuthSignIn.answersSignIn(Uri.parse("app.mailcrane:/oauth2redirect?code=a&state=b\uDC00")))
        assertFalse(OAuthSignIn.answersSignIn(Uri.parse("app.mailcrane:/oauth2redirect?code=a&state=b&x=\uDE00\uD83D")))
        assertTrue(OAuthSignIn.answersSignIn(Uri.parse("app.mailcrane:/oauth2redirect?code=a&state=b&x=\uD83D\uDE00")))
    }

    // #2542: the code is read as the core reads it. One the core reads as empty (bytes that aren't UTF-8, only a
    // raw tab or newline) leaves the screen waiting, as the core keeps the sign-in open for the real redirect.
    @Test
    fun aLoginHintThatIsNotWellFormedUtf16IsNotSent() {
        // #2565 review: a lone surrogate pasted into the email field would throw in the core's string converter.
        assertNull(OAuthSignIn.hintToSend("ana\uD800@example.org"))
        assertNull(OAuthSignIn.hintToSend("\uDC00"))
        assertNull(OAuthSignIn.hintToSend(null))
        assertEquals("ana@example.org", OAuthSignIn.hintToSend("ana@example.org"))
        assertEquals("zo\u00eb\uD83D\uDE00@example.org", OAuthSignIn.hintToSend("zo\u00eb\uD83D\uDE00@example.org"))
    }

    @Test
    fun aCodeTheCoreReadsAsEmptyDoesNotAnswerTheSignIn() {
        fun answers(query: String) = OAuthSignIn.answersSignIn(Uri.parse("app.mailcrane:/oauth2redirect?$query"))
        assertFalse(answers("code=%FF&state=b"))
        assertFalse(answers("code=\t&state=b"))
        assertFalse(answers("code=\n\r&state=b"))
        assertFalse(answers("code=%E2%82&state=b"))
        // The core trims spaces and C0 controls from the end of the URL, which is the query's end with no fragment.
        assertFalse(answers("state=b&code= "))
        assertFalse(answers("state=b&code=\u0001"))
        assertTrue(answers("state=b&code=x\u0001"))
        assertTrue(answers("state=b&code= #f"))
        // Only the first code counts, as in the core.
        assertFalse(answers("code=&code=x&state=b"))
        // An escaped tab is a tab the core keeps; an escape that isn't one is kept as it is.
        assertTrue(answers("code=%09&state=b"))
        assertTrue(answers("code=%zz&state=b"))
        assertTrue(answers("code=a%E2%82%ACb&state=b"))
        assertTrue(answers("code=\tx&state=b"))
        // Names are decoded too.
        assertTrue(answers("co%64e=x&state=b"))
        assertTrue(answers("%65rror=access_denied&state=b"))
        assertTrue(answers("err\tor&state=b"))
    }

    @Test
    fun theRedirectUriIsAPrivateUseScheme() {
        // RFC 8252 §7.1: reverse domain of the app, single slash.
        assertTrue(OAuthSignIn.isRedirect(Uri.parse(OAuthSignIn.REDIRECT_URI)))
    }

    // #1150: a result is held until the screen that asked for it takes it, exactly once.
    private var now = 0L

    private fun fresh(owner: String?): Long {
        OAuthSignIn.clock = { now }
        return OAuthSignIn.begin(owner)
    }

    @Test
    fun aResultWithNoScreenCollectingIsTakenByTheNextOne() {
        // 1: reported while the screen was recreated; the new screen takes it once.
        val attempt = fresh("setup-x")
        OAuthSignIn.report(OAuthResult.SignedIn("x"), attempt)
        val pending = OAuthSignIn.pending.value
        assertEquals(OAuthResult.SignedIn("x"), pending?.result)
        assertEquals(OAuthResult.SignedIn("x"), OAuthSignIn.take(attempt, "setup-x"))
        assertNull("exactly once", OAuthSignIn.take(attempt, "setup-x"))
    }

    @Test
    fun theOwnerIsRespected() {
        // 2: account 7's result isn't setup's (no owner), and stays for account 7.
        val attempt = fresh("account-7")
        OAuthSignIn.report(OAuthResult.SignedIn("y"), attempt)
        assertNull(OAuthSignIn.take(attempt, null))
        assertEquals(OAuthResult.SignedIn("y"), OAuthSignIn.take(attempt, "account-7"))
    }

    @Test
    fun aResultForAnOlderSignInIsDropped() {
        // 3: a new sign-in clears the old one's result, and a late report for it lands nowhere.
        val first = fresh(null)
        val second = OAuthSignIn.begin(null)
        OAuthSignIn.report(OAuthResult.SignedIn("late"), first)
        assertNull(OAuthSignIn.pending.value)
        assertNull(OAuthSignIn.take(second, null))
        OAuthSignIn.report(OAuthResult.SignedIn("mine"), second)
        assertEquals(OAuthResult.SignedIn("mine"), OAuthSignIn.take(second, null))
    }

    @Test
    fun returnedNeverReplacesTheFinalResult() {
        // 4: Returned then SignedIn ends on SignedIn; a late Returned doesn't undo it.
        val attempt = fresh(null)
        OAuthSignIn.report(OAuthResult.Returned, attempt)
        OAuthSignIn.report(OAuthResult.SignedIn("z"), attempt)
        OAuthSignIn.report(OAuthResult.Returned, attempt)
        assertEquals(OAuthResult.SignedIn("z"), OAuthSignIn.take(attempt, null))
    }

    @Test
    fun aRedirectIsCreditedToTheSignInItsStateBelongsTo() {
        // #1150 self-review: an older tab's redirect is that sign-in's, not whichever started last.
        val first = OAuthSignIn.begin(null, "state-setup")
        val second = OAuthSignIn.begin("sign-in-again-7", "state-7")
        val setupTab = OAuthSignIn.attemptFor(Uri.parse("app.mailcrane:/oauth2redirect?code=a&state=state-setup"))
        assertEquals(first, setupTab?.first)
        assertNull(setupTab?.second)
        val accountTab = OAuthSignIn.attemptFor(Uri.parse("app.mailcrane:/oauth2redirect?code=a&state=state-7"))
        assertEquals(second, accountTab?.first)
        assertEquals("sign-in-again-7", accountTab?.second)
        assertNull(OAuthSignIn.attemptFor(Uri.parse("app.mailcrane:/oauth2redirect?code=a&state=forged")))
    }

    @Test
    fun aResultNotTakenInTenMinutesIsGone() {
        // 5: the result expires.
        val attempt = fresh(null)
        OAuthSignIn.report(OAuthResult.SignedIn("old"), attempt)
        now += OAuthSignIn.PENDING_TTL_MS + 1
        assertNull(OAuthSignIn.take(attempt, null))
        assertNull(OAuthSignIn.pending.value)
    }

    @Test
    fun theSignInTabOpensInATaskOfItsOwn() {
        // #1953 review: MainActivity is singleTask, so a launcher tap closes whatever sits above it in its task.
        // A tab opened there would close while the user fetched a 2FA code; in its own task it stays.
        // An Activity, as the sign-in screens pass: an Application context would need the flag anyway.
        val activity = Robolectric.buildActivity(Activity::class.java).setup().get()
        assertTrue(OAuthSignIn.open(activity, Uri.parse("https://accounts.example/auth?state=s")))
        val started = shadowOf(activity).nextStartedActivity
        assertEquals(Intent.ACTION_VIEW, started.action)
        assertTrue(started.flags and Intent.FLAG_ACTIVITY_NEW_TASK != 0)
    }
}
