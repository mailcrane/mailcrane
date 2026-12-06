package app.mailcrane.ui.message

import android.app.Application
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import app.mailcrane.core.UnsubscribeInfo
import app.mailcrane.core.UnsubscribeMailto
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** #1057: the unsubscribe dialog, for an email it can send, names the address and the account, and offers Send and Edit first. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class UnsubscribeConfirmTest {
    @get:Rule
    val compose = createComposeRule()

    @Test
    fun itNamesBothAddressesAndEachButtonDoesItsOwnThing() {
        val taps = mutableListOf<String>()
        compose.setContent {
            MailcraneTheme {
                UnsubscribeDialog(
                    info =
                        UnsubscribeInfo(
                            sender = "News",
                            oneClick = false,
                            mailto = UnsubscribeMailto("unsub@lists.example.org", null, null),
                            webUrl = null,
                        ),
                    method = UnsubscribeMethod.EMAIL,
                    onConfirm = { taps += "compose" },
                    onDismiss = { taps += "dismiss" },
                    email =
                        UnsubscribeEmail(
                            from = "me@example.com",
                            subject = "unsubscribe",
                            body = "Remove me",
                            onSend = { taps += "send" },
                            onEdit = { taps += "edit" },
                        ),
                )
            }
        }
        compose
            .onNodeWithText(
                "Mailcrane will send an unsubscribe email to \u2066unsub@lists.example.org\u2069 from " +
                    "\u2066me@example.com\u2069.",
                substring = true,
            ).assertIsDisplayed()
        // What will be sent is shown (#1089 review).
        // The addresses and subject each in their own isolate (#1449).
        compose.onNodeWithText("Subject: \u2068unsubscribe\u2069", substring = true).assertIsDisplayed()
        compose.onNodeWithText("Remove me", substring = true).assertIsDisplayed()
        compose.onNodeWithTag("unsubscribe-edit").performClick()
        compose.onNodeWithTag("unsubscribe-send").performClick()
        assertEquals(listOf("edit", "send"), taps)
    }
}
