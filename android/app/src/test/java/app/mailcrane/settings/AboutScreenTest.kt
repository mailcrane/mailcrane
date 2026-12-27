package app.mailcrane.settings

import android.app.Application
import android.provider.Settings
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.click
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTouchInput
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.BuildConfig
import app.mailcrane.R
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class AboutScreenTest {
    @get:Rule
    val compose = createComposeRule()

    private val opened = mutableListOf<String>()

    private fun show() {
        compose.setContent {
            MailcraneTheme {
                AboutContent(
                    version = AppVersion(name = "0.1.0-rc.1", code = 100, commit = "81755b8"),
                    onBack = {},
                    onOpen = { opened += it },
                )
            }
        }
    }

    @Test
    fun showsTheVersionAndCommit() {
        show()
        compose.onNodeWithText("Version 0.1.0-rc.1 (100)").assertIsDisplayed()
        compose.onNodeWithText("Built from commit 81755b8").assertIsDisplayed()
    }

    @Test
    fun nothingOpensUntilALinkIsTapped() {
        show()
        assertTrue(opened.isEmpty())
        compose.onNodeWithText("Privacy policy").performScrollTo().performClick()
        assertEquals(listOf("https://mailcrane.app/privacy/"), opened)
    }

    @Test
    fun eachRowOpensItsPage() {
        show()
        for (title in listOf("Website", "Privacy policy", "Source code", "Licence")) {
            compose.onNodeWithText(title).performScrollTo().performClick()
        }
        assertEquals(
            listOf(AboutLinks.WEBSITE, AboutLinks.PRIVACY, AboutLinks.SOURCE, AboutLinks.LICENCE),
            opened,
        )
    }

    @Test
    fun linksGoOnlyToTheProjectsOwnSitesOverHttps() {
        val allowed = setOf("mailcrane.app", "github.com")
        for (url in listOf(AboutLinks.WEBSITE, AboutLinks.PRIVACY, AboutLinks.SOURCE, AboutLinks.LICENCE)) {
            val uri = android.net.Uri.parse(url)
            assertEquals(url, "https", uri.scheme)
            assertTrue(url, uri.host in allowed)
        }
    }

    @Test
    fun theBuildRecordsACommitOrSaysUnknown() {
        val commit = BuildConfig.GIT_COMMIT
        assertTrue(commit, commit == "unknown" || Regex("[0-9a-f]{7}").matches(commit))
    }

    private fun folding(expected: Boolean) = SemanticsMatcher.expectValue(CraneFolding, expected)

    /** Taps the logo [times] times, [gapMs] apart on the test clock, and lets the next frame draw. */
    private fun tapLogo(
        times: Int,
        gapMs: Long = 100,
    ) {
        repeat(times) {
            compose.onNodeWithTag("about_logo").performTouchInput { click() }
            compose.mainClock.advanceTimeBy(gapMs)
        }
    }

    /** #1060: the logo folds a crane after seven quick taps, and only then. */
    @Test
    fun sevenQuickTapsFoldTheCrane() {
        compose.mainClock.autoAdvance = false
        show()
        tapLogo(6)
        compose.onNodeWithTag("about_logo").assert(folding(false))
        tapLogo(1)
        compose.onNodeWithTag("about_logo").assert(folding(true))
        // It lasts about 2.5 s, then the logo is back.
        compose.mainClock.advanceTimeBy(CRANE_FOLD_MS + 500L)
        compose.onNodeWithTag("about_logo").assert(folding(false))
        // The count started again: seven more fold it again.
        tapLogo(7)
        compose.onNodeWithTag("about_logo").assert(folding(true))
    }

    @Test
    fun aPauseOverHalfASecondStartsTheCountAgain() {
        compose.mainClock.autoAdvance = false
        show()
        tapLogo(3)
        compose.mainClock.advanceTimeBy(600)
        tapLogo(4)
        compose.onNodeWithTag("about_logo").assert(folding(false))
    }

    @Test
    fun tapsWhileItFoldsAreIgnored() {
        compose.mainClock.autoAdvance = false
        show()
        tapLogo(7)
        compose.onNodeWithTag("about_logo").assert(folding(true))
        // Seven more during the fold neither restart it nor queue a second one.
        tapLogo(7)
        compose.mainClock.advanceTimeBy(CRANE_FOLD_MS.toLong())
        compose.onNodeWithTag("about_logo").assert(folding(false))
        compose.mainClock.advanceTimeBy(CRANE_FOLD_MS.toLong())
        compose.onNodeWithTag("about_logo").assert(folding(false))
    }

    @Test
    fun withAnimationsOffSevenTapsStartNothing() {
        val resolver = ApplicationProvider.getApplicationContext<Application>().contentResolver
        Settings.Global.putFloat(resolver, Settings.Global.ANIMATOR_DURATION_SCALE, 0f)
        try {
            compose.mainClock.autoAdvance = false
            show()
            tapLogo(7)
            compose.onNodeWithTag("about_logo").assert(folding(false))
        } finally {
            Settings.Global.putFloat(resolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f)
        }
    }

    /** The logo reads as the app's name, not as a button, and the fold isn't announced. */
    @Test
    fun theLogoIsDecorativeForTalkBack() {
        show()
        val node = compose.onNodeWithTag("about_logo").fetchSemanticsNode().config
        val name = ApplicationProvider.getApplicationContext<Application>().getString(R.string.app_name)
        assertEquals(listOf(name), node[SemanticsProperties.ContentDescription])
        assertFalse(SemanticsActions.OnClick in node)
        assertFalse(SemanticsProperties.Role in node)
        assertFalse(SemanticsProperties.LiveRegion in node)
    }
}
