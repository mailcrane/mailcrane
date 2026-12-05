package app.mailcrane.ui.message

import android.app.Application
import android.content.res.Configuration
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.ui.theme.LocalDarkMessageBodies
import app.mailcrane.ui.theme.LocalDarkTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** #1602: Dark message bodies darken only when the web view will, so no page shows black text on the dark screen. */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class DarkMessageBodyTest {
    @get:Rule
    val compose = createComposeRule()

    /** What the reader decides with the in-app Dark theme and Dark message bodies on, for a configuration. */
    private fun decidedWith(night: Int): Boolean? {
        val base = ApplicationProvider.getApplicationContext<Application>().resources.configuration
        val configuration =
            Configuration(base).apply { uiMode = (uiMode and Configuration.UI_MODE_NIGHT_MASK.inv()) or night }
        var darken: Boolean? = null
        compose.setContent {
            CompositionLocalProvider(
                LocalConfiguration provides configuration,
                LocalDarkTheme provides true,
                LocalDarkMessageBodies provides true,
            ) { darken = darkenMessageBody() }
        }
        compose.waitForIdle()
        return darken
    }

    @Test
    fun inAppDarkOnALightConfigurationShowsThePaperCard() {
        // The in-app Dark choice hasn't reached the activity's configuration yet.
        assertEquals(false, decidedWith(Configuration.UI_MODE_NIGHT_NO))
    }

    @Test
    fun inAppDarkOnANightConfigurationDarkens() {
        assertEquals(true, decidedWith(Configuration.UI_MODE_NIGHT_YES))
    }

    private fun darkens(
        darkTheme: Boolean = true,
        darkBodies: Boolean = true,
        nightConfiguration: Boolean = true,
        supported: Boolean = true,
    ) = darkensMessageBody(darkTheme, darkBodies, nightConfiguration, supported)

    @Test
    fun everyConditionIsNeeded() {
        assertTrue(darkens())
        assertFalse(darkens(darkTheme = false))
        assertFalse(darkens(darkBodies = false))
        assertFalse(darkens(nightConfiguration = false))
        assertFalse(darkens(supported = false))
    }
}
