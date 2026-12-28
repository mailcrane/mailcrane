package app.mailcrane.ui.message

import android.app.Application
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.core.MessageAddress
import app.mailcrane.core.MessageBody
import app.mailcrane.core.MessageDetail
import app.mailcrane.core.Priority
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * #3219 review: a placeholder for a message whose headers couldn't be read (#3214) opens with no sender or subject.
 * Its header says what it is rather than "No subject".
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class UnreadableHeaderTest {
    @get:Rule
    val compose = createComposeRule()

    private val app = ApplicationProvider.getApplicationContext<Application>()

    private val placeholder =
        MessageDetail(
            priority = Priority.NORMAL,
            id = 1,
            folderId = 7,
            from = MessageAddress("", ""),
            to = emptyList(),
            cc = emptyList(),
            date = 1_764_700_000,
            subject = "",
            isSeen = true,
            isFlagged = false,
            body = MessageBody.NotDownloaded,
            attachments = emptyList(),
            unreadable = true,
        )

    @Test
    fun aPlaceholderSaysItCouldNotBeRead() {
        compose.setContent { MailcraneTheme { Headers(placeholder, expanded = false, onToggle = {}) } }
        compose.onNodeWithText(app.getString(R.string.message_unreadable_subject)).assertExists()
        compose.onNodeWithText(app.getString(R.string.message_no_subject)).assertDoesNotExist()
    }

    @Test
    fun aBlankSubjectStillSaysNoSubject() {
        compose.setContent {
            MailcraneTheme { Headers(placeholder.copy(unreadable = false), expanded = false, onToggle = {}) }
        }
        compose.onNodeWithText(app.getString(R.string.message_no_subject)).assertExists()
    }
}
