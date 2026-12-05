package app.mailcrane.ui.message

import android.app.Application
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.core.MessageAddress
import app.mailcrane.core.MessageBody
import app.mailcrane.core.MessageDetail
import app.mailcrane.core.Priority
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** #1376: a reply's trailing quote is folded behind "Show quoted text" and opens on a tap. */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class QuotedTextTest {
    @get:Rule
    val compose = createComposeRule()

    private val app = ApplicationProvider.getApplicationContext<Application>()

    private fun message(body: MessageBody) =
        MessageDetail(
            priority = Priority.NORMAL,
            id = 1,
            folderId = 7,
            from = MessageAddress("Ben", "ben@example.org"),
            to = listOf(MessageAddress("Me", "me@example.org")),
            cc = emptyList(),
            date = 1_764_700_000,
            subject = "Re: Lunch",
            isSeen = true,
            isFlagged = false,
            body = body,
            attachments = emptyList(),
        )

    private val plainReply = message(MessageBody.Plain("Thanks!", quoted = "On Tue, Ben wrote:\n> line 1"))

    private val screen = { m: MessageDetail ->
        @androidx.compose.runtime.Composable {
            MailcraneTheme {
                MessageContent(
                    state = MessageState.Ready(m, remoteAllowed = false),
                    onBack = {},
                    onRetry = {},
                    onLoadRemoteImages = {},
                    inlinePart = { null },
                    onOpenLink = {},
                )
            }
        }
    }

    @Test
    fun theQuoteIsFoldedUntilTappedAndTheChoiceSurvivesARotation() {
        val restore = StateRestorationTester(compose)
        restore.setContent { screen(plainReply)() }
        val toggle = compose.onNodeWithTag(MESSAGE_QUOTED_TOGGLE)
        toggle.performScrollTo().assertTextEquals(app.getString(R.string.message_show_quoted))
        compose.onNodeWithTag("message-plain").assertTextEquals("Thanks!")
        compose.onNodeWithTag(MESSAGE_QUOTED_PLAIN).assertDoesNotExist()

        toggle.performClick()
        compose.waitForIdle()
        toggle.assertTextEquals(app.getString(R.string.message_hide_quoted))
        compose.onNodeWithTag(MESSAGE_QUOTED_PLAIN).assertTextEquals("On Tue, Ben wrote:\n> line 1")

        restore.emulateSavedInstanceStateRestore()
        compose.onNodeWithTag(MESSAGE_QUOTED_PLAIN).assertExists()

        compose.onNodeWithTag(MESSAGE_QUOTED_TOGGLE).performClick()
        compose.waitForIdle()
        compose.onNodeWithTag(MESSAGE_QUOTED_PLAIN).assertDoesNotExist()
    }

    @Test
    fun aShownQuoteStaysShownWhenTheMessageIsReadAgainAcrossARotation() {
        // #1603 QA row 3: a rotation or font-scale change reads the message again through the loading state.
        val restore = StateRestorationTester(compose)
        var state by mutableStateOf<MessageState>(MessageState.Ready(plainReply, remoteAllowed = false))
        restore.setContent {
            MailcraneTheme {
                MessageContent(
                    state = state,
                    onBack = {},
                    onRetry = {},
                    onLoadRemoteImages = {},
                    inlinePart = { null },
                    onOpenLink = {},
                )
            }
        }
        compose.onNodeWithTag(MESSAGE_QUOTED_TOGGLE).performScrollTo().performClick()
        compose.waitForIdle()
        compose.onNodeWithTag(MESSAGE_QUOTED_PLAIN).assertExists()

        state = MessageState.Loading
        compose.waitForIdle()
        restore.emulateSavedInstanceStateRestore()
        state = MessageState.Ready(plainReply, remoteAllowed = false)
        compose.waitForIdle()
        compose.onNodeWithTag(MESSAGE_QUOTED_PLAIN).assertExists()

        // Another message opens folded.
        state = MessageState.Ready(plainReply.copy(id = 2), remoteAllowed = false)
        compose.waitForIdle()
        compose.onNodeWithTag(MESSAGE_QUOTED_PLAIN).assertDoesNotExist()
    }

    @Test
    fun aShownQuoteStaysShownWhenTheReaderMovesIntoTheTwoPaneLayout() {
        // #1603 QA row 3: in landscape the reader is composed beside the list, in another place, where remembered
        // state starts afresh. The screen's view model holds the choice and passes it in.
        var twoPane by mutableStateOf(false)
        var shownFor by mutableStateOf<Long?>(null)
        compose.setContent {
            MailcraneTheme {
                val reader =
                    @Composable {
                        MessageContent(
                            state = MessageState.Ready(plainReply, remoteAllowed = false),
                            onBack = {},
                            onRetry = {},
                            onLoadRemoteImages = {},
                            inlinePart = { null },
                            onOpenLink = {},
                            quoteShownFor = shownFor,
                            onToggleQuote = { id -> shownFor = if (shownFor == id) null else id },
                        )
                    }
                if (twoPane) {
                    Row {
                        Box(Modifier.weight(1f)) {}
                        Box(Modifier.weight(1f)) { reader() }
                    }
                } else {
                    reader()
                }
            }
        }
        compose.onNodeWithTag(MESSAGE_QUOTED_TOGGLE).performScrollTo().performClick()
        compose.waitForIdle()
        assertEquals(plainReply.id, shownFor)

        twoPane = true
        compose.waitForIdle()
        compose.onNodeWithTag(MESSAGE_QUOTED_PLAIN).assertExists()
        compose.onNodeWithTag(MESSAGE_QUOTED_TOGGLE).assertTextEquals(app.getString(R.string.message_hide_quoted))
    }

    @Test
    fun aMessageWithNoQuoteHasNoButton() {
        compose.setContent { screen(message(MessageBody.Plain("Hello", quoted = null)))() }
        compose.onNodeWithTag("message-plain").assertExists()
        compose.onNodeWithTag(MESSAGE_QUOTED_TOGGLE).assertDoesNotExist()
    }

    @Test
    fun anHtmlQuoteIsASecondDocumentShownOnTap() {
        val html =
            MessageBody.Html(
                html = "<p>Thanks!</p>",
                remoteBlocked = 0u,
                trackersRemoved = 0u,
                trackers = emptyList(),
                links = emptyList(),
                quotedHtml = "<blockquote>older</blockquote>",
            )
        compose.setContent { screen(message(html))() }
        compose.onNodeWithTag("message-html").assertExists()
        compose.onNodeWithTag(MESSAGE_QUOTED_HTML).assertDoesNotExist()
        compose.onNodeWithTag(MESSAGE_QUOTED_TOGGLE).performScrollTo().performClick()
        compose.waitForIdle()
        compose.onNodeWithTag(MESSAGE_QUOTED_HTML).assertExists()
    }
}
