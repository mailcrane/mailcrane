package app.mailcrane.ui.message

import android.app.Application
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** #1057: the unsubscribe confirm names the address and the account, and Send and Edit first do their own thing. */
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
                UnsubscribeConfirm(
                    to = "unsub@lists.example.org",
                    from = "me@example.com",
                    onSend = { taps += "send" },
                    onEdit = { taps += "edit" },
                    onDismiss = { taps += "dismiss" },
                )
            }
        }
        compose
            .onNodeWithText("Send an unsubscribe email to unsub@lists.example.org from me@example.com?")
            .assertIsDisplayed()
        compose.onNodeWithTag("unsubscribe-edit").performClick()
        compose.onNodeWithTag("unsubscribe-send").performClick()
        assertEquals(listOf("edit", "send"), taps)
    }
}
