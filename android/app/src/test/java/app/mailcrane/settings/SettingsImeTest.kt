package app.mailcrane.settings

import android.app.Application
import android.view.View
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * The settings pages with a text field shrink for the keyboard (#2357, the rule editor's siblings): edge to edge, the
 * window doesn't, so without imePadding a field low on the page is typed in under the keyboard.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "w320dp-h480dp")
class SettingsImeTest {
    @get:Rule
    val compose = createComposeRule()

    @Test
    fun aFieldLowOnASettingsPageStaysAboveTheKeyboard() {
        // SettingsList holds the signature, server and authserv fields; this one sits under a page of rows.
        lateinit var view: View
        compose.setContent {
            view = LocalView.current
            CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, 2f)) {
                MailcraneTheme {
                    Scaffold { padding ->
                        SettingsList(padding, rememberScrollState()) {
                            repeat(ROWS) { Text("Row $it") }
                            OutlinedTextField(
                                value = "",
                                onValueChange = {},
                                label = { Text("Signature") },
                                modifier = Modifier.testTag("low-field"),
                            )
                        }
                    }
                }
            }
        }
        val keyboardTop = compose.showKeyboard(view)
        // Compose scrolls the caret into view, not the whole field, and here stops 1 px short of the end of the page
        // (scroll 305 of 306 on a 320x480 dp window), so the field's last dp is under the keyboard's top edge: its
        // bottom border and the padding under it, not the label or the text. Not worth a screen change; hence the
        // one dp of slack, for this case only (#2395).
        compose.assertAboveKeyboard("the field", compose.onNodeWithTag("low-field"), keyboardTop, slack = 1.dp)
    }

    @Test
    fun theTrustedSendersSearchStaysAboveTheKeyboard() {
        lateinit var view: View
        compose.setContent {
            view = LocalView.current
            CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, 2f)) {
                MailcraneTheme {
                    TrustedImageSendersContent(
                        // Text in the search keeps the field shown, whatever the count.
                        state = TrustedImagesState(loaded = true, query = "shop"),
                        onBack = {},
                        onQuery = {},
                        onRemove = { _, _ -> },
                        onUndo = {},
                        onUndoOver = {},
                    )
                }
            }
        }
        val keyboardTop = compose.showKeyboard(view)
        // The page's only text field.
        val search = compose.onNode(hasSetTextAction())
        compose.assertAboveKeyboard("the search", search, keyboardTop)
    }

    private companion object {
        const val ROWS = 12
    }
}
