package app.mailcrane.ui.compose

import android.app.Application
import androidx.compose.material3.TextFieldDefaults
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.style.ResolvedTextDirection.Ltr
import androidx.compose.ui.text.style.ResolvedTextDirection.Rtl
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/**
 * #1344, same root cause: what's typed in Subject and the body takes its direction from its own first strong
 * character, paragraph by paragraph in the body, whatever the device's layout direction.
 */
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class FieldDirectionTest {
    @get:Rule
    val compose = createComposeRule()

    private val arabic = "هذا نص تجريبي بالعربية مع English words و 123 رقم."
    private val english = "An English paragraph with عربي inside."

    private fun layout(tag: String): TextLayoutResult {
        val results = mutableListOf<TextLayoutResult>()
        compose
            .onNodeWithTag(tag)
            .fetchSemanticsNode()
            .config[SemanticsActions.GetTextLayoutResult]
            .action!!
            .invoke(results)
        return results.first()
    }

    @Test
    fun anArabicSubjectIsRightToLeft() {
        val state = ComposeUiState(subject = arabic, subjectRevision = 1)
        compose.setContent {
            MailcraneTheme {
                SubjectField(
                    state = state,
                    onSubjectChange = { _, _ -> },
                    enabled = true,
                    colors = TextFieldDefaults.colors(),
                )
            }
        }
        compose.waitForIdle()
        assertEquals(Rtl, layout("compose-subject").getParagraphDirection(1))
    }

    @Test
    fun eachBodyParagraphTakesItsOwnDirection() {
        val body = "$arabic\n\n$english"
        val state = ComposeUiState(body = body, bodyRevision = 1, plainTextOnly = true)
        compose.setContent {
            MailcraneTheme {
                RichBodyField(
                    state = state,
                    onBodyChange = { _, _ -> },
                    actions = RichTextActions(),
                    enabled = true,
                    colors = TextFieldDefaults.colors(),
                )
            }
        }
        compose.waitForIdle()
        val result = layout("compose-body")
        assertEquals(listOf(Rtl, Ltr), listOf(1, arabic.length + 3).map { result.getParagraphDirection(it) })
    }
}
