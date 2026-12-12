package app.mailcrane.ui.theme

import android.app.Application
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.layout.Column
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.test.junit4.createComposeRule
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.io.File

/** Outlined buttons draw their border in `outline`, which meets 3:1, not `outlineVariant` (#395). */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class OutlinedButtonBorderTest {
    @get:Rule
    val compose = createComposeRule()

    @Test
    fun anEnabledButtonsBorderIsTheOutlineInBothThemes() {
        var light: BorderStroke? = null
        var dark: BorderStroke? = null
        compose.setContent {
            Column {
                MailcraneTheme(darkTheme = false) { light = outlinedButtonBorder() }
                MailcraneTheme(darkTheme = true) { dark = outlinedButtonBorder() }
            }
        }
        compose.waitForIdle()
        assertEquals(SolidColor(MailcraneLightColors.outline), light?.brush)
        assertEquals(SolidColor(MailcraneDarkColors.outline), dark?.brush)
    }

    /**
     * #2043: every `OutlinedButton` in the app passes a `border`, so none falls back to Material's
     * `outlineVariant`, below 3:1. A source scan: the app's own buttons, read from `src/main/java`.
     */
    @Test
    fun everyOutlinedButtonPassesABorder() {
        val sources = File("src/main/java")
        assertTrue("no sources at ${sources.absolutePath}", sources.isDirectory)
        val call = Regex("""\bOutlinedButton\(""")
        val missing = mutableListOf<String>()
        var calls = 0
        sources.walkTopDown().filter { it.extension == "kt" }.forEach { file ->
            val text = file.readText()
            call.findAll(text).forEach { match ->
                calls++
                if ("border =" !in arguments(text, match.range.last + 1)) {
                    val line = text.substring(0, match.range.first).count { it == '\n' } + 1
                    missing += "${file.name}:$line"
                }
            }
        }
        assertTrue("found no OutlinedButton call at all", calls > 0)
        assertTrue("OutlinedButton without border = outlinedButtonBorder(): $missing", missing.isEmpty())
    }

    /** The text of a call's arguments, from just after its `(` to the matching `)`. */
    private fun arguments(
        text: String,
        start: Int,
    ): String {
        var depth = 1
        var i = start
        while (i < text.length && depth > 0) {
            when (text[i]) {
                '(' -> depth++
                ')' -> depth--
            }
            i++
        }
        return text.substring(start, i)
    }
}
