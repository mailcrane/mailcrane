package app.mailcrane.ui.message

import android.app.Application
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import app.mailcrane.core.DisplayNameWarning
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class DisplayNameBannerTest {
    @get:Rule
    val compose = createComposeRule()

    @Test
    fun bannerNamesBothAddresses() {
        val warning = DisplayNameWarning(claimed = "ceo@example.com", actual = "attacker@example.net")
        compose.setContent { MailcraneTheme { DisplayNameBanner(warning) } }
        compose.onNodeWithTag("display-name-banner").assertIsDisplayed()
        compose.onNodeWithText("Check who sent this", substring = true, useUnmergedTree = true).assertExists()
        compose
            .onNodeWithText(
                "The name says \u2068ceo@example.com\u2069, but this message was sent from " +
                    "\u2066attacker@example.net\u2069.",
                useUnmergedTree = true,
            ).assertExists()
    }

    /** #2672 review: a claim in the address itself says so, with the real domain. */
    @Test
    fun anAddressClaimSaysTheAddressShowsIt() {
        val warning =
            DisplayNameWarning(claimed = "security@yourbank.example", actual = "attacker.example", inAddress = true)
        compose.setContent { MailcraneTheme { DisplayNameBanner(warning) } }
        compose
            .onNodeWithText(
                "The address shows \u2068security@yourbank.example\u2069, but this message was sent from " +
                    "\u2066attacker.example\u2069.",
                useUnmergedTree = true,
            ).assertExists()
    }

    @Test
    fun nothingWithoutAWarning() {
        compose.setContent { MailcraneTheme { DisplayNameBanner(null) } }
        compose.onNodeWithTag("display-name-banner").assertDoesNotExist()
    }
}
