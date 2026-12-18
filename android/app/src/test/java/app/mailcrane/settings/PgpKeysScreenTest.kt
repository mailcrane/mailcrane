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
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import app.mailcrane.R
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.PgpKeyEntry
import app.mailcrane.core.PgpKeySource
import app.mailcrane.core.PgpPeerKey
import app.mailcrane.core.PgpSecretKind
import app.mailcrane.core.PgpSecretState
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

/** The OpenPGP keys screen (#529 part a): its rows, fingerprints, dialogs and passphrase fields. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class PgpKeysScreenTest {
    @get:Rule
    val compose = createComposeRule()

    private val alice = AccountSummary(1, "alice@example.org", "Alice")
    private val carol = AccountSummary(2, "carol@example.org", "Carol")
    private val requests = SecureWindowRequests()

    /** Noon UTC on [day], so the date is that day in any zone a test runs in. */
    private fun noon(day: LocalDate) = day.atStartOfDay(ZoneOffset.UTC).plusHours(12).toEpochSecond()

    private val now = noon(LocalDate.of(2026, 12, 18))

    private fun show(
        state: PgpKeysState,
        accounts: List<AccountSummary> = listOf(alice),
        actions: PgpActions = PgpActions(),
    ) = compose.setContent {
        MailcraneTheme {
            CompositionLocalProvider(LocalSecureWindowRequests provides requests) {
                PgpKeysContent(state, accounts, onBack = {}, actions = actions, nowSeconds = now)
            }
        }
    }

    private fun loaded(
        keys: List<PgpKeyEntry> = emptyList(),
        peers: List<PgpPeerKey> = emptyList(),
    ) = PgpKeysState(accountId = 1, keys = keys, peers = peers)

    @Test
    fun noKeysExplainsAndOffersCreateAndImport() {
        var created = 0
        var picked = 0
        show(loaded(), actions = PgpActions(create = { created++ }, pick = { picked++ }))
        compose.onNodeWithText("No key for this account yet.", substring = true).assertIsDisplayed()
        compose.onNodeWithTag(PGP_CREATE_TAG).performClick()
        compose.onNodeWithTag(PGP_IMPORT_TAG).performClick()
        assertEquals(1, created)
        assertEquals(1, picked)
        // One account: no picker.
        compose.onAllNodesWithText("Account").assertCountEquals(0)
    }

    @Test
    fun aFingerprintIsMonospacedInGroupsAndReadGroupByGroup() {
        val fingerprint = "0123456789abcdef0123456789abcdef01234567"
        show(loaded(keys = listOf(pgpKey(fingerprint))))
        compose
            .onNodeWithTag(PGP_FINGERPRINT_TAG)
            .assert(
                hasContentDescription(
                    "Fingerprint: 0123, 4567, 89AB, CDEF, 0123, 4567, 89AB, CDEF, 0123, 4567",
                ),
            )
        // Its children are cleared: TalkBack never reads the run of hex as one word.
        compose
            .onNodeWithTag(PGP_FINGERPRINT_TAG)
            .assert(SemanticsMatcher.keyNotDefined(SemanticsProperties.Text))
        // What is drawn: upper case, in groups of four.
        compose
            .onNodeWithText("0123 4567 89AB CDEF 0123 4567 89AB CDEF 0123 4567", useUnmergedTree = true)
            .assertExists()
    }

    @Test
    fun aKeyRowReadsAsOneLineWithItsDatesAndState() {
        val expired = noon(LocalDate.of(2026, 1, 2))
        show(loaded(keys = listOf(pgpKey(expiresAt = expired))))
        compose.onNode(hasContentDescription("alice@example.org, Created ", substring = true)).assertIsDisplayed()
        compose
            .onNode(hasContentDescription(" · Expired 2 Jan 2026, Your key", substring = true))
            .assertIsDisplayed()
    }

    /** #2490: an own key reads "Your key" whether it was made here or imported; nothing claims where it came from. */
    @Test
    fun generatedAndImportedOwnKeysGetTheSameLabel() {
        // The core lists both as MINE (a secret part is stored); nothing the screen sees tells them apart.
        val generated = pgpKey(fingerprint = "AB12".repeat(10), addresses = listOf("alice@example.org"))
        val imported = pgpKey(fingerprint = "CD34".repeat(10), addresses = listOf("bob@example.org"))
        show(loaded(keys = listOf(generated, imported)))
        for (address in listOf("alice@example.org", "bob@example.org")) {
            compose
                .onNode(hasContentDescription("$address, Created ", substring = true))
                .performScrollTo()
                .assert(hasContentDescription(", Your key", substring = true))
        }
        // The row clears its children's semantics: its content description is what TalkBack reads.
        compose.onAllNodes(hasContentDescription(", Your key", substring = true)).assertCountEquals(2)
        // The old label, split so that the literal stays out of the tree (#2490 greps android for it).
        val oldLabel = "Created" + " here"
        compose.onAllNodes(hasContentDescription(oldLabel, substring = true)).assertCountEquals(0)
    }

    @Test
    fun ownKeysOfferEveryExportAndDelete() {
        val key = pgpKey()
        var saved = 0
        var shared = 0
        var exported = 0
        var deleted = 0
        show(
            loaded(keys = listOf(key)),
            actions =
                PgpActions(
                    savePublic = { saved++ },
                    sharePublic = { shared++ },
                    exportSecret = { exported++ },
                    delete = { deleted++ },
                ),
        )
        compose.onNodeWithTag(PGP_SAVE_PUBLIC_TAG).performClick()
        compose.onNodeWithTag(PGP_SHARE_PUBLIC_TAG).performClick()
        compose.onNodeWithTag(PGP_EXPORT_SECRET_TAG).performClick()
        compose.onNode(hasContentDescription("Delete key alice@example.org")).performClick()
        assertEquals(listOf(1, 1, 1, 1), listOf(saved, shared, exported, deleted))
    }

    @Test
    fun anImportedPublicKeyHasNoSecretExport() {
        show(loaded(keys = listOf(pgpKey(secret = PgpSecretState.NONE, source = PgpKeySource.IMPORTED))))
        compose.onNodeWithText("Imported public keys").assertIsDisplayed()
        compose.onAllNodesWithTag(PGP_EXPORT_SECRET_TAG).assertCountEquals(0)
        compose.onAllNodesWithTag(PGP_SAVE_PUBLIC_TAG).assertCountEquals(1)
    }

    @Test
    fun aChangedContactKeyIsMarkedAndCanBeAcknowledged() {
        val peer = pgpPeer(keyChangedAt = noon(LocalDate.of(2026, 12, 1)))
        var acknowledged = 0
        show(loaded(peers = listOf(peer)), actions = PgpActions(acknowledge = { acknowledged++ }))
        compose
            .onNode(hasContentDescription("bob@example.org, Their key changed on 1 Dec 2026", substring = true))
            .performScrollTo()
            .assertIsDisplayed()
        compose.onNodeWithTag(PGP_ACKNOWLEDGE_TAG).performScrollTo().performClick()
        assertEquals(1, acknowledged)
    }

    @Test
    fun anUnchangedContactKeyHasNoAcknowledge() {
        show(loaded(peers = listOf(pgpPeer())))
        compose.onAllNodesWithTag(PGP_PEER_ROW_TAG).assertCountEquals(1)
        compose.onAllNodesWithTag(PGP_ACKNOWLEDGE_TAG).assertCountEquals(0)
    }

    @Test
    fun moreContactsLoadOnRequest() {
        var more = 0
        show(
            loaded(peers = listOf(pgpPeer())).copy(peersMore = true),
            actions = PgpActions(morePeers = { more++ }),
        )
        compose.onNodeWithTag(PGP_MORE_PEERS_TAG).performScrollTo().performClick()
        assertEquals(1, more)
    }

    @Test
    fun unusableKeysAreExplainedWithARemoveButton() {
        var asked = 0
        show(loaded().copy(unusable = 2), actions = PgpActions(removeUnusable = { asked++ }))
        compose.onNodeWithText("moving to a new phone", substring = true).assertIsDisplayed()
        compose.onNodeWithTag(PGP_REMOVE_UNUSABLE_TAG).performClick()
        assertEquals(1, asked)
    }

    @Test
    fun noUnusableKeysNoRemoveButton() {
        show(loaded())
        compose.onAllNodesWithTag(PGP_REMOVE_UNUSABLE_TAG).assertCountEquals(0)
    }

    @Test
    fun theDeleteDialogWarnsAboutEncryptedMail() {
        var confirmed = 0
        show(
            loaded(keys = listOf(pgpKey())).copy(dialog = PgpDialog.Delete(pgpKey())),
            actions = PgpActions(confirmDelete = { confirmed++ }),
        )
        compose.onNodeWithText("Delete key alice@example.org?").assertIsDisplayed()
        compose.onNodeWithTag(PGP_CONFIRM_TAG).performClick()
        assertEquals(1, confirmed)
    }

    @Test
    fun theImportDialogAsksForTheLockedKeysPassphraseInASecureWindow() {
        var typed: String? = null
        show(
            loaded().copy(
                dialog = PgpDialog.Import(1, listOf(pgpPreview(secret = PgpSecretKind.LOCKED)), needsPassphrase = true),
            ),
            actions = PgpActions(import = { typed = it }),
        )
        compose.onNodeWithText("Bob <bob@example.org>").assertIsDisplayed()
        compose.onNodeWithTag(PGP_CONFIRM_TAG).assertIsNotEnabled()
        compose.onNodeWithTag(PGP_PASSPHRASE_TAG).performTextInput("correct horse")
        compose.onNodeWithTag(PGP_CONFIRM_TAG).assertIsEnabled().performClick()
        assertEquals("correct horse", typed)
        compose.runOnIdle { assertEquals(1, requests.count.value) }
    }

    @Test
    fun aWrongPassphraseEmptiesTheFieldAndSaysSo() {
        var state by mutableStateOf(
            loaded().copy(
                dialog = PgpDialog.Import(1, listOf(pgpPreview(secret = PgpSecretKind.LOCKED)), needsPassphrase = true),
            ),
        )
        compose.setContent {
            MailcraneTheme {
                CompositionLocalProvider(LocalSecureWindowRequests provides requests) {
                    PgpKeysContent(state, listOf(alice), onBack = {}, actions = PgpActions(), nowSeconds = now)
                }
            }
        }
        compose.onNodeWithTag(PGP_PASSPHRASE_TAG).performTextInput("wrong one")
        compose.onNodeWithText("Show").performClick()
        compose.onNodeWithText("wrong one").assertIsDisplayed()
        state =
            state.copy(
                dialog =
                    PgpDialog.Import(
                        1,
                        listOf(pgpPreview(secret = PgpSecretKind.LOCKED)),
                        needsPassphrase = true,
                        attempt = 1,
                        wrongPassphrase = true,
                    ),
            )
        compose.onNodeWithText("That passphrase isn't right.", substring = true).assertIsDisplayed()
        compose.onAllNodesWithText("wrong one").assertCountEquals(0)
    }

    @Test
    fun theSecretExportWarnsAndTakesTwoPassphrases() {
        var given: Pair<String, String>? = null
        show(
            loaded().copy(dialog = PgpDialog.ExportSecret(pgpKey())),
            actions = PgpActions(confirmExportSecret = { a, b -> given = a to b }),
        )
        compose.onNodeWithText("Anyone with this file", substring = true).assertIsDisplayed()
        compose.onNodeWithTag(PGP_CONFIRM_TAG).assertIsNotEnabled()
        compose.onNodeWithTag(PGP_PASSPHRASE_TAG).performTextInput("one passphrase")
        compose.onNodeWithTag(PGP_REPEAT_TAG).performTextInput("one passphrase")
        compose.onNodeWithTag(PGP_CONFIRM_TAG).performClick()
        assertEquals("one passphrase" to "one passphrase", given)
        compose.runOnIdle { assertEquals(1, requests.count.value) }
    }

    @Test
    fun aMismatchIsSaid() {
        show(
            loaded().copy(
                dialog = PgpDialog.ExportSecret(pgpKey(), attempt = 1, problem = R.string.pgp_passphrase_mismatch),
            ),
        )
        compose.onNodeWithText("The two passphrases aren't the same.").assertIsDisplayed()
    }

    /** #529: a rotation keeps the dialog but not what was typed: the passphrase is never in saved state. */
    @Test
    fun aRotationKeepsTheDialogAndEmptiesTheField() {
        val restorer = StateRestorationTester(compose)
        restorer.setContent {
            MailcraneTheme {
                CompositionLocalProvider(LocalSecureWindowRequests provides requests) {
                    PgpKeysContent(
                        loaded().copy(dialog = PgpDialog.ExportSecret(pgpKey())),
                        listOf(alice),
                        onBack = {},
                        actions = PgpActions(),
                        nowSeconds = now,
                    )
                }
            }
        }
        compose.onNodeWithTag(PGP_PASSPHRASE_TAG).performTextInput("s3cret passphrase")
        compose.onAllNodesWithText("Show")[0].performClick()
        compose.onNodeWithText("s3cret passphrase").assertIsDisplayed()
        restorer.emulateSavedInstanceStateRestore()
        compose.onNode(hasTestTag(PGP_PASSPHRASE_TAG)).assertIsDisplayed()
        compose.onAllNodesWithText("s3cret passphrase").assertCountEquals(0)
    }

    @Test
    fun severalAccountsGetAPicker() {
        show(loaded(), accounts = listOf(alice, carol))
        compose.onNodeWithText("Account").assertIsDisplayed()
    }

    @Test
    fun theTestKeysOnlyNoteShows() {
        show(loaded().copy(testKeysOnly = true))
        compose.onAllNodesWithText("This test build takes only keys", substring = true).assertCountEquals(1)
    }
}
