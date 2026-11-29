package app.mailcrane.ui.messagelist

import android.app.Application
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.core.ColourFlag
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.ui.components.ColourFlagDots
import app.mailcrane.ui.components.ColourFlagSheet
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** Colour flags in the app (#262 part B): dots on rows, named for TalkBack, and the sheet that sets them. */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class ColourFlagsUiTest {
    @get:Rule
    val compose = createComposeRule()

    private val resources = ApplicationProvider.getApplicationContext<Application>().resources

    private val message =
        MessageSummary(
            priority = Priority.NORMAL,
            id = 1,
            fromName = "Ana",
            fromAddr = "ana@example.org",
            subject = "Lunch",
            snippet = "",
            date = 0,
            isSeen = true,
            isFlagged = false,
            hasAttachments = false,
            colourFlags = listOf(ColourFlag.WORK, ColourFlag.TO_DO),
        )

    @Test
    fun talkBackNamesTheColoursOfARow() {
        val said = rowDescription(message, "Ana", "Lunch", "", resources)
        assertTrue(said, said.contains("Colour flags: Work, To do."))
        val plain = rowDescription(message.copy(colourFlags = emptyList()), "Ana", "Lunch", "", resources)
        assertTrue(plain, !plain.contains("Colour flags"))
    }

    @Test
    fun aRowShowsAtMostThreeDotsThenTheRest() {
        compose.setContent { MailcraneTheme { ColourFlagDots(ColourFlag.entries.toList()) } }
        compose.onNodeWithText("+2").assertExists()
    }

    @Test
    fun theSheetTicksTheSetColoursAndTogglesOne() {
        val toggled = mutableListOf<Pair<ColourFlag, Boolean>>()
        compose.setContent {
            MailcraneTheme {
                ColourFlagSheet(
                    on = setOf(ColourFlag.WORK),
                    onToggle = { flag, on -> toggled += flag to on },
                    onDismiss = {},
                )
            }
        }
        compose.onNodeWithText("Work").assertIsOn()
        compose.onNodeWithText("Later").assertIsOff().performClick()
        compose.onNodeWithText("Work").performClick()
        assertEquals(listOf(ColourFlag.LATER to true, ColourFlag.WORK to false), toggled)
    }
}
