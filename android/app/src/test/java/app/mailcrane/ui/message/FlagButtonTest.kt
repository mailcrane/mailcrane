package app.mailcrane.ui.message

import android.app.Application
import androidx.compose.foundation.layout.Row
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.io.File

/**
 * #1370: the reader's Flag button shows flagged by shape, not by colour alone. A flagged message draws the filled
 * star and is labelled "Remove flag"; an unflagged one draws the outline star and is labelled "Flag".
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class FlagButtonTest {
    @get:Rule
    val compose = createComposeRule()

    private fun draws(icon: Int) = SemanticsMatcher.expectValue(DrawnIconKey, icon)

    @Test
    fun theStarIsFilledWhenFlagged() {
        assertEquals(R.drawable.ic_mc_star_filled, flagIcon(true))
        assertEquals(R.drawable.ic_mc_star, flagIcon(false))
    }

    /** The shape follows the state, so a toggle that lands, or one rolled back, turns it with the label. */
    @Test
    fun shapeAndLabelChangeTogether() {
        var flagged by mutableStateOf(false)
        compose.setContent {
            MailcraneTheme {
                Row {
                    MessageToolbarActions(
                        flagged = flagged,
                        moveTargets = emptyList(),
                        actions = MessageActions(onToggleFlag = { flagged = !flagged }),
                        barWidth = 411.dp,
                    )
                }
            }
        }
        compose
            .onNodeWithContentDescription("Flag")
            .assert(draws(R.drawable.ic_mc_star))
            // The label names the action; no state words are added (as for the read button, #511).
            .assert(SemanticsMatcher.keyNotDefined(SemanticsProperties.StateDescription))
            .performClick()
        compose
            .onNodeWithContentDescription("Remove flag")
            .assert(draws(R.drawable.ic_mc_star_filled))
            .assert(SemanticsMatcher.keyNotDefined(SemanticsProperties.StateDescription))
        compose.onNodeWithContentDescription("Flag").assertDoesNotExist()

        // A failed flag rolls back: the outline star comes back with "Flag".
        flagged = false
        compose.onNodeWithContentDescription("Flag").assert(draws(R.drawable.ic_mc_star))
    }

    /** In a bar too narrow for it, the star moves into More, filled and labelled "Remove flag" there too (#1458). */
    @Test
    fun aFlaggedStarInTheMenuIsFilledToo() {
        compose.setContent {
            MailcraneTheme {
                Row {
                    MessageToolbarActions(
                        flagged = true,
                        moveTargets = emptyList(),
                        actions = MessageActions(),
                        barWidth = 104.dp,
                    )
                }
            }
        }
        compose.onNodeWithContentDescription("More options").performClick()
        compose.onNodeWithText("Remove flag").assert(draws(R.drawable.ic_mc_star_filled))
    }

    /** The drawable is design/build.py's output, copied unchanged (AGENTS.md §5), stroked and filled. */
    @Test
    fun theDrawableIsTheGeneratedOne() {
        var root = File(System.getProperty("user.dir")!!).absoluteFile
        while (!File(root, "design/build.py").exists()) root = root.parentFile ?: error("no design/build.py above")
        val generated = File(root, "design/ui-icons/android-vector/ic_mc_star_filled.xml").readText()
        val copied = File(root, "android/app/src/main/res/drawable/ic_mc_star_filled.xml").readText()
        assertEquals(generated, copied)
        assertTrue("filled", "android:fillColor" in copied)
        assertTrue("stroked", "android:strokeColor" in copied)
    }
}
