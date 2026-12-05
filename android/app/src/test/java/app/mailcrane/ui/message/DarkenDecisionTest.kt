package app.mailcrane.ui.message

import org.junit.Assert.assertEquals
import org.junit.Test

/**
 * #1602: the reader darkens an HTML message only when WebView will darken it, so an unstyled
 * message is never black text on the dark screen. Otherwise it goes on the paper card.
 */
class DarkenDecisionTest {
    private data class Row(
        val darkTheme: Boolean,
        val darkBodies: Boolean,
        val sdk: Int,
        val configNight: Boolean,
        val expected: Boolean,
    )

    @Test
    fun darkensOnlyWhenTheConfigurationIsNightToo() {
        val rows =
            listOf(
                // In-app Dark on a light system configuration: the paper card (failed before #1602).
                Row(darkTheme = true, darkBodies = true, sdk = 33, configNight = false, expected = false),
                Row(darkTheme = true, darkBodies = true, sdk = 33, configNight = true, expected = true),
                Row(darkTheme = true, darkBodies = true, sdk = 35, configNight = true, expected = true),
                Row(darkTheme = true, darkBodies = false, sdk = 33, configNight = true, expected = false),
                Row(darkTheme = true, darkBodies = true, sdk = 32, configNight = true, expected = false),
                Row(darkTheme = false, darkBodies = true, sdk = 33, configNight = true, expected = false),
            )
        for (row in rows) {
            assertEquals(
                row.toString(),
                row.expected,
                shouldDarken(row.darkTheme, row.darkBodies, row.sdk, row.configNight),
            )
        }
    }
}
