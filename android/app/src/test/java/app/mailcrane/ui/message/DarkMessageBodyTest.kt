package app.mailcrane.ui.message

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** #1602: Dark message bodies darken only when the web view will, so no page shows black text on the dark screen. */
class DarkMessageBodyTest {
    private fun darkens(
        darkTheme: Boolean = true,
        darkBodies: Boolean = true,
        nightConfiguration: Boolean = true,
        supported: Boolean = true,
    ) = darkensMessageBody(darkTheme, darkBodies, nightConfiguration, supported)

    @Test
    fun inAppDarkOnALightConfigurationShowsThePaperCard() {
        // The in-app Dark choice hasn't reached the activity's configuration yet.
        assertFalse(darkens(nightConfiguration = false))
    }

    @Test
    fun darkThemeAndNightConfigurationDarken() {
        assertTrue(darkens())
    }

    @Test
    fun anyMissingConditionKeepsThePageUndarkened() {
        assertFalse(darkens(darkTheme = false))
        assertFalse(darkens(darkBodies = false))
        assertFalse(darkens(supported = false))
    }
}
