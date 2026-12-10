package app.mailcrane.ui.account

import android.app.Application
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertHasNoClickAction
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import app.mailcrane.core.ConnectionSecurity
import app.mailcrane.core.DiscoveredSettings
import app.mailcrane.core.Field
import app.mailcrane.core.FieldProblem
import app.mailcrane.core.MailServer
import app.mailcrane.core.ServerConfig
import app.mailcrane.core.SettingsSource
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** Setup's steps (#906: Google Workspace after Continue; #885: the server's own words). */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class SetupStepsTest {
    @get:Rule
    val compose = createComposeRule()

    private fun found(handledByGoogle: Boolean) =
        DiscoveredSettings(
            source = SettingsSource.ISPDB,
            sourceDomain = if (handledByGoogle) "google.com" else "example.org",
            providerName = null,
            imap =
                ServerConfig(
                    if (handledByGoogle) "imap.gmail.com" else "imap.example.org",
                    993u,
                    ConnectionSecurity.TLS,
                ),
            smtp =
                ServerConfig(
                    if (handledByGoogle) "smtp.gmail.com" else "smtp.example.org",
                    465u,
                    ConnectionSecurity.TLS,
                ),
            username = "ana@example.org",
            handledByGoogle = handledByGoogle,
        )

    private fun confirm(
        handledByGoogle: Boolean,
        googleSignIn: Boolean,
        actions: ManualSetupActions = ManualSetupActions(),
    ) = compose.setContent {
        MailcraneTheme {
            ConfirmStepContent(
                ManualSetupUiState(
                    email = "ana@example.org",
                    step = SetupStep.CONFIRM,
                    found = found(handledByGoogle),
                    googleSignIn = googleSignIn,
                ),
                actions,
            )
        }
    }

    /**
     * The confirm step with live state: typing changes the password and clears its error, as
     * [ManualSetupViewModel]'s `edit(Field.PASSWORD)` does (#998).
     */
    private fun liveConfirm(
        handledByGoogle: Boolean,
        password: String = "",
        error: SetupError? = null,
        googleSignIn: Boolean = true,
    ): () -> ManualSetupUiState {
        var state by mutableStateOf(
            ManualSetupUiState(
                email = "ana@example.org",
                step = SetupStep.CONFIRM,
                found = found(handledByGoogle),
                googleSignIn = googleSignIn,
                password = password,
                error = error,
                // As discovery leaves it: no field errors on the confirm step.
            ),
        )
        compose.setContent {
            MailcraneTheme {
                ConfirmStepContent(
                    state,
                    ManualSetupActions(
                        onPasswordChange = {
                            state =
                                state.copy(password = it, fieldErrors = state.fieldErrors - Field.PASSWORD)
                        },
                    ),
                )
            }
        }
        return { state }
    }

    private fun typeTwoCharacters() {
        compose.onNode(hasSetTextAction()).performScrollTo().performTextInput("a")
        compose.waitForIdle()
        // The field is still there after the first keystroke (#998).
        compose.onNode(hasSetTextAction()).performScrollTo().performTextInput("b")
    }

    @Test
    fun thePasswordAskedForOnTheConfirmStepStaysWhileTyping() {
        val state = liveConfirm(handledByGoogle = false)
        typeTwoCharacters()
        assertEquals("ab", state().password)
    }

    @Test
    fun anAppPasswordForAWorkspaceDomainCanBeTyped() {
        val state = liveConfirm(handledByGoogle = true)
        compose.onNodeWithText("Use an app password instead").performScrollTo().performClick()
        typeTwoCharacters()
        assertEquals("ab", state().password)
    }

    @Test
    fun anAppPasswordRequiredCanBeTypedOnTheConfirmStep() {
        // SMTP 534 (#814): the card says an app password is needed, and the field is there to type it.
        val state =
            liveConfirm(
                handledByGoogle = false,
                password = "x",
                error = SetupError(SetupFailure.APP_PASSWORD_REQUIRED),
            )
        typeTwoCharacters()
        assertEquals(3, state().password.length)
    }

    @Test
    fun aRefusedPasswordCanBeCorrectedInABuildWithoutGoogleSignIn() {
        val state =
            liveConfirm(
                handledByGoogle = false,
                password = "x",
                error = SetupError(SetupFailure.AUTH_FAILED),
                googleSignIn = false,
            )
        typeTwoCharacters()
        assertEquals(3, state().password.length)
    }

    @Test
    fun anAppPasswordForAWorkspaceDomainReplacesTheStepOnePassword() {
        // A password typed on step one is usually the account's own, which Workspace refuses: the field is offered.
        val state = liveConfirm(handledByGoogle = true, password = "secret")
        compose.onNodeWithText("Use an app password instead").performScrollTo().performClick()
        typeTwoCharacters()
        assertEquals(8, state().password.length)
    }

    @Test
    fun aRefusedPasswordCanBeCorrectedOnTheConfirmStep() {
        // The server refused the password typed on step one: it shows as a card, and the field is offered here.
        val state = liveConfirm(handledByGoogle = false, password = "x", error = SetupError(SetupFailure.AUTH_FAILED))
        typeTwoCharacters()
        assertEquals(3, state().password.length)
    }

    @Test
    fun stepOneOffersNoGoogleButtonForAnAddressThatIsntGmail() {
        compose.setContent {
            MailcraneTheme {
                EmailStepContent(
                    ManualSetupUiState(email = "ana@example.org", googleSignIn = true),
                    ManualSetupActions(),
                )
            }
        }
        compose.onAllNodesWithText("Sign in with Google").assertCountEquals(0)
        compose.onNodeWithText("Continue").assertExists()
    }

    @Test
    fun aGoogleWorkspaceDomainOffersSignInWithGoogleFirstAndAnAppPasswordAfter() {
        var google = 0
        var submitted = 0
        confirm(
            handledByGoogle = true,
            googleSignIn = true,
            actions = ManualSetupActions(onSignInWithGoogle = { google++ }, onSubmit = { submitted++ }),
        )
        compose.onNodeWithText("handled by Google Workspace", substring = true).assertExists()
        compose.onAllNodesWithText("Use these settings").assertCountEquals(0)
        compose.onNodeWithText("Sign in with Google").performScrollTo().performClick()
        assertEquals(1, google)
        // An app password, for admins who allow it: today's password login.
        compose.onNodeWithText("Use an app password instead").performScrollTo().performClick()
        compose.onNodeWithText("Use these settings").performScrollTo().performClick()
        assertEquals(1, submitted)
    }

    @Test
    fun theGoogleOfferKeepsEditSettings() {
        // #939 review.
        var edited = 0
        confirm(
            handledByGoogle = true,
            googleSignIn = true,
            actions = ManualSetupActions(onEditSettings = { edited++ }),
        )
        compose.onNodeWithText("Edit settings").performScrollTo().performClick()
        assertEquals(1, edited)
    }

    @Test
    fun whenNothingWasFoundTheFormStillOffersGoogle() {
        // #939 review: discovery found nothing or timed out for a domain Google may host.
        var google = 0
        compose.setContent {
            MailcraneTheme {
                ManualFormContent(
                    ManualSetupUiState(email = "ana@example.org", step = SetupStep.MANUAL, googleSignIn = true),
                    ManualSetupActions(onSignInWithGoogle = { google++ }),
                )
            }
        }
        compose.onNodeWithText("Sign in with Google").performScrollTo().performClick()
        assertEquals(1, google)
    }

    @Test
    fun aDomainHostedElsewhereShowsNoGoogleOption() {
        confirm(handledByGoogle = false, googleSignIn = true)
        compose.onAllNodesWithText("Sign in with Google").assertCountEquals(0)
        compose.onNodeWithText("Use these settings").assertExists()
    }

    @Test
    fun aBuildWithoutGoogleSignInNeverOffersIt() {
        // Debug builds (#405).
        confirm(handledByGoogle = true, googleSignIn = false)
        compose.onAllNodesWithText("Sign in with Google").assertCountEquals(0)
        compose.onNodeWithText("Use these settings").assertExists()
    }

    @Test
    fun theServersWordsShowBesideTheFailureAsPlainText() {
        // #885: Gmail's `NO [ALERT] …` is still the generic credentials failure, with the server's line under it.
        compose.setContent {
            MailcraneTheme {
                ErrorCard(
                    SetupError(
                        SetupFailure.AUTH_FAILED,
                        MailServer.IMAP,
                        serverMessage = "Sign in at https://example.org/app-passwords",
                    ),
                )
            }
        }
        compose
            .onNodeWithText("Message from the server: \u2068Sign in at https://example.org/app-passwords\u2069")
            .assertExists()
        // Not tappable: no link, no click.
        compose.onNodeWithTag("setup-server-message").assertHasNoClickAction()
    }

    @Test
    fun aFailureWithoutServerWordsShowsTodaysTextOnly() {
        compose.setContent {
            MailcraneTheme { ErrorCard(SetupError(SetupFailure.APP_PASSWORD_REQUIRED, MailServer.SMTP)) }
        }
        compose.onAllNodesWithText("Message from the server", substring = true).assertCountEquals(0)
        compose.onNodeWithText("app password", substring = true).assertExists()
    }

    @Test
    fun aRefusedNameSaysWhatIsWrongWithIt() {
        // #1775 review: a pasted name with an invisible override is refused; the name field says so in its own words,
        // while other fields keep the shared message.
        compose.setContent {
            MailcraneTheme {
                ManualFormContent(
                    ManualSetupUiState(
                        email = "ana@example.org",
                        step = SetupStep.MANUAL,
                        fieldErrors =
                            mapOf(
                                Field.DISPLAY_NAME to FieldProblem.INVALID_CHARACTERS,
                                Field.USERNAME to FieldProblem.INVALID_CHARACTERS,
                            ),
                    ),
                    ManualSetupActions(),
                )
            }
        }
        compose.onNodeWithText("characters that reverse the text", substring = true).assertExists()
        compose.onAllNodesWithText("characters that reverse the text", substring = true).assertCountEquals(1)
        compose.onNodeWithText("Contains characters that aren’t allowed here").performScrollTo().assertExists()
    }
}
