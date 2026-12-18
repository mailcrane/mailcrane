package app.mailcrane.settings

import android.app.Application
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isDialog
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import app.mailcrane.R
import app.mailcrane.core.AccountSummary
import app.mailcrane.security.LocalSecureWindowRequests
import app.mailcrane.security.SecureWindowRequests
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.time.LocalDate
import java.time.ZoneOffset

/** The S/MIME certificates screen (#669): its empty state, rows, the password dialog and its dialogs. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class SmimeCertificatesScreenTest {
    @get:Rule
    val compose = createComposeRule()

    private val ann = AccountSummary(1, "ann@example.org", "Ann")
    private val bob = AccountSummary(2, "bob@example.org", "Bob")
    private val requests = SecureWindowRequests()

    /** Noon UTC on [day], so the date is that day in any zone a test runs in. */
    private fun noon(day: LocalDate) = day.atStartOfDay(ZoneOffset.UTC).plusHours(12).toEpochSecond()

    private val now = noon(LocalDate.of(2026, 12, 18))

    private fun show(
        state: SmimeCertificatesState,
        accounts: List<AccountSummary> = listOf(ann),
        actions: SmimeActions = SmimeActions(),
    ) = compose.setContent {
        MailcraneTheme {
            CompositionLocalProvider(LocalSecureWindowRequests provides requests) {
                SmimeCertificatesContent(state, accounts, onBack = {}, actions = actions, nowSeconds = now)
            }
        }
    }

    @Test
    fun theEmptyStateExplainsAndHasOneButton() {
        var picked = 0
        show(
            SmimeCertificatesState(accountId = 1, certificates = emptyList()),
            actions = SmimeActions(pick = { picked++ }),
        )
        compose
            .onNodeWithText("Import a certificate file (.p12 or .pfx)", substring = true)
            .assertTextContains("can't be exported again.", substring = true)
        compose.onAllNodesWithTag(SMIME_IMPORT_TAG).assertCountEquals(1)
        compose.onNodeWithTag(SMIME_IMPORT_TAG).assertTextContains("Import a certificate").performClick()
        assertEquals(1, picked)
        // One account: no picker.
        compose.onAllNodesWithText("Account").assertCountEquals(0)
    }

    @Test
    fun severalAccountsGetAPicker() {
        show(SmimeCertificatesState(accountId = 2, certificates = emptyList()), accounts = listOf(ann, bob))
        compose.onNodeWithText("Account").assertIsDisplayed()
        compose.onNodeWithText("bob@example.org").assertIsDisplayed()
    }

    @Test
    fun aRowSaysItsAddressValidityAndKeyInWordsAndTalkBackReadsThemTogether() {
        val certificate =
            smimeCert(
                addresses = listOf("alice@example.org", "a@example.org", "b@example.org"),
                notAfter = noon(LocalDate.of(2027, 12, 12)),
                hardwareBacked = true,
                canSign = false,
            )
        show(SmimeCertificatesState(accountId = 1, certificates = listOf(certificate)))
        compose
            .onNode(
                hasContentDescription(
                    "alice@example.org +2, Valid until 12 Dec 2027, Key in secure hardware, Can't sign",
                ),
            ).assertIsDisplayed()
            .performClick()
        // The tap shows the details: the fingerprint in groups of four.
        compose.onNodeWithText("ABAB ABAB", substring = true).assertIsDisplayed()
        compose.onNodeWithText("CN=Alice,O=Example").assertIsDisplayed()
    }

    @Test
    fun anExpiredCertificateSaysSoInWordsAndAMissingKeyToo() {
        val expired =
            smimeCert(
                notAfter = noon(LocalDate.of(2025, 3, 1)),
                hasKey = false,
            )
        show(SmimeCertificatesState(accountId = 1, certificates = listOf(expired)))
        // The row speaks as one node, so its words are in its description.
        compose
            .onNode(hasContentDescription("Expired on 1 Mar 2025", substring = true))
            .assertIsDisplayed()
            .assert(
                hasContentDescription("The key isn't on this phone: it can't sign or decrypt", substring = true),
            )
        compose.onAllNodesWithText("Import a certificate file", substring = true).assertCountEquals(0)
    }

    @Test
    fun theSoftwareKeyIsNamed() {
        show(SmimeCertificatesState(accountId = 1, certificates = listOf(smimeCert())))
        compose
            .onNode(hasContentDescription("Key in the phone's software storage", substring = true))
            .assertIsDisplayed()
    }

    @Test
    fun removeAsksFirstAndSaysWhatItDeletes() {
        var asked: String? = null
        var confirmed = 0
        val certificate = smimeCert()
        show(
            SmimeCertificatesState(accountId = 1, certificates = listOf(certificate), confirmRemove = certificate),
            actions = SmimeActions(askRemove = { asked = it.fingerprint }, confirmRemove = { confirmed++ }),
        )
        compose.onNodeWithText("Remove the certificate for alice@example.org?").assertIsDisplayed()
        compose
            .onNodeWithText("Mailcrane will delete its private key from this phone.", substring = true)
            .assertTextContains("unless you import the file again", substring = true)
        compose.onNode(hasContentDescription("Remove the certificate for alice@example.org")).assertIsDisplayed()
        compose.onNode(hasText("Remove") and hasAnyAncestor(isDialog())).performClick()
        assertEquals(1, confirmed)
        assertEquals(null, asked)
    }

    @Test
    fun aFailureShowsItsSentence() {
        show(
            SmimeCertificatesState(
                accountId = 1,
                certificates = emptyList(),
                error = SmimeError(R.string.smime_import_failed_title, R.string.smime_failure_weak_key),
            ),
        )
        compose.onNodeWithText("Couldn't import the certificate").assertIsDisplayed()
        compose.onNodeWithText("RSA under 2048 bits", substring = true).assertIsDisplayed()
    }

    @Test
    fun importNeedsAPasswordOrNoPasswordTicked() {
        val sent = mutableListOf<String>()
        show(
            SmimeCertificatesState(accountId = 1, certificates = emptyList(), prompt = SmimePasswordPrompt()),
            actions = SmimeActions(import = { sent += it }),
        )
        // The dialog keeps the window secure while it is open.
        compose.runOnIdle { assertEquals(1, requests.count.value) }
        compose.onNodeWithTag(SMIME_IMPORT_BUTTON_TAG).assertIsNotEnabled()
        compose.onNodeWithTag(SMIME_NO_PASSWORD_TAG).performClick()
        compose.onNodeWithTag(SMIME_IMPORT_BUTTON_TAG).assertIsEnabled().performClick()
        assertEquals(listOf(""), sent)
        compose.onNodeWithTag(SMIME_NO_PASSWORD_TAG).performClick()
        compose.onNodeWithTag(SMIME_IMPORT_BUTTON_TAG).assertIsNotEnabled()
        compose.onNodeWithTag(SMIME_PASSWORD_FIELD_TAG).performTextInput("s3cret")
        compose.onNodeWithTag(SMIME_IMPORT_BUTTON_TAG).assertIsEnabled().performClick()
        assertEquals(listOf("", "s3cret"), sent)
        // Masked until Show.
        compose.onNodeWithTag(SMIME_PASSWORD_FIELD_TAG).assert(shows("••••••"))
        compose.onNodeWithText("Show").performClick()
        compose.onNodeWithTag(SMIME_PASSWORD_FIELD_TAG).assert(shows("s3cret"))
    }

    @Test
    fun whileImportingTheButtonsAreOff() {
        show(
            SmimeCertificatesState(
                accountId = 1,
                certificates = emptyList(),
                prompt = SmimePasswordPrompt(importing = true),
            ),
        )
        compose.onNodeWithText("Importing…").assertIsDisplayed()
        compose.onNodeWithTag(SMIME_IMPORT_BUTTON_TAG).assertIsNotEnabled()
        compose.onNodeWithText("Cancel").assertIsNotEnabled()
    }

    @Test
    fun aWrongPasswordEmptiesTheFieldAndSaysSo() {
        var state by mutableStateOf(
            SmimeCertificatesState(accountId = 1, certificates = emptyList(), prompt = SmimePasswordPrompt()),
        )
        compose.setContent {
            MailcraneTheme {
                CompositionLocalProvider(LocalSecureWindowRequests provides requests) {
                    SmimeCertificatesContent(
                        state,
                        listOf(ann),
                        onBack = {},
                        actions = SmimeActions(),
                        nowSeconds = now,
                    )
                }
            }
        }
        compose.onNodeWithTag(SMIME_PASSWORD_FIELD_TAG).performTextInput("wrong")
        state = state.copy(prompt = SmimePasswordPrompt(attempt = 1, wrongPassword = true))
        compose.onNodeWithText("That password doesn't open the file.", substring = true).assertIsDisplayed()
        compose.onNodeWithTag(SMIME_IMPORT_BUTTON_TAG).assertIsNotEnabled()
    }

    /** #669: a rotation keeps the dialog but not what was typed: the password is never in saved state. */
    @Test
    fun aRotationKeepsTheDialogAndEmptiesTheField() {
        val restorer = StateRestorationTester(compose)
        restorer.setContent {
            MailcraneTheme {
                CompositionLocalProvider(LocalSecureWindowRequests provides requests) {
                    SmimeCertificatesContent(
                        SmimeCertificatesState(
                            accountId = 1,
                            certificates = emptyList(),
                            prompt = SmimePasswordPrompt(),
                        ),
                        listOf(ann),
                        onBack = {},
                        actions = SmimeActions(),
                        nowSeconds = now,
                    )
                }
            }
        }
        compose.onNodeWithTag(SMIME_PASSWORD_FIELD_TAG).performTextInput("s3cret")
        compose.onNodeWithText("Show").performClick()
        compose.onNodeWithText("s3cret").assertIsDisplayed()
        restorer.emulateSavedInstanceStateRestore()
        compose.onNode(hasTestTag(SMIME_PASSWORD_DIALOG_TAG)).assertIsDisplayed()
        compose.onAllNodesWithText("s3cret").assertCountEquals(0)
        compose.onNodeWithTag(SMIME_IMPORT_BUTTON_TAG).assertIsNotEnabled()
    }

    @Test
    fun aListThatCantBeReadOffersATryAgain() {
        var retried = 0
        show(SmimeCertificatesState(accountId = 1, loadFailed = true), actions = SmimeActions(retry = { retried++ }))
        compose.onNodeWithText("Your certificates couldn't be read.").assertIsDisplayed()
        compose.onNodeWithText("Try again").performClick()
        assertEquals(1, retried)
    }

    @Test
    fun noAccountSaysToAddOne() {
        show(SmimeCertificatesState(), accounts = emptyList())
        compose.onNodeWithText("Add an email account first", substring = true).assertIsDisplayed()
        compose.onAllNodesWithTag(SMIME_IMPORT_TAG).assertCountEquals(0)
    }

    @Test
    fun theFingerprintIsGroupedInFours() {
        assertEquals("ABCD EF01 23", smimeFingerprint("ABCDEF0123"))
        assertEquals("a@example.org +1", smimeTitle(smimeCert(addresses = listOf("a@example.org", "b@example.org"))))
        assertEquals("CN=Alice,O=Example", smimeTitle(smimeCert(addresses = emptyList())))
    }

    /** What the field draws on screen (the visual text, not the typed input). */
    private fun shows(visible: String) =
        SemanticsMatcher("draws \"$visible\"") {
            it.config.getOrElseNullable(SemanticsProperties.EditableText) { null }?.text == visible
        }
}
