package app.mailcrane.ui.message

import android.app.Application
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.material3.lightColorScheme
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.performSemanticsAction
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.BuildConfig
import app.mailcrane.R
import app.mailcrane.core.CannotDecryptReason
import app.mailcrane.core.CryptoCoverage
import app.mailcrane.core.CryptoEncryption
import app.mailcrane.core.CryptoSignature
import app.mailcrane.core.CryptoStatus
import app.mailcrane.core.MessageAddress
import app.mailcrane.core.MessageBody
import app.mailcrane.core.MessageDetail
import app.mailcrane.core.Priority
import app.mailcrane.ui.theme.MailcraneLightExtendedColors
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class CryptoBannerTest {
    @get:Rule
    val compose = createComposeRule()

    private class Row(
        val name: String,
        val status: CryptoStatus,
        val tone: CryptoTone,
        val spoken: String,
    )

    private val fpr = "0123456789ABCDEF0123456789ABCDEF01234567"
    private val sender = "ana@example.org"

    private fun status(
        signature: CryptoSignature,
        encryption: CryptoEncryption = CryptoEncryption.Decrypted,
        coverage: CryptoCoverage = CryptoCoverage.WHOLE,
    ) = CryptoStatus(encryption, signature, coverage)

    /** #529's truth table and docs/encryption.md's reading rules: one row per state. */
    private val rows: List<Row> =
        listOf(
            Row(
                "decrypted, valid, on file, whole",
                status(CryptoSignature.Valid(fpr, true)),
                CryptoTone.POSITIVE,
                "Encrypted · Signed by \u2066ana@example.org\u2069",
            ),
            Row(
                "valid but not the key on file",
                status(CryptoSignature.Valid(fpr, false)),
                CryptoTone.WARNING,
                "Signed by a key that isn't the one on file for \u2066ana@example.org\u2069",
            ),
            Row(
                "signed only, valid, on file",
                status(CryptoSignature.Valid(fpr, true), encryption = CryptoEncryption.None),
                CryptoTone.NEUTRAL,
                "Signed by \u2066ana@example.org\u2069",
            ),
            Row(
                "unknown key with an id",
                status(CryptoSignature.UnknownKey("89ABCDEF01234567")),
                CryptoTone.NEUTRAL,
                "Signed by an unknown key \u206689AB CDEF 0123 4567\u2069",
            ),
            Row(
                "unknown key, no id",
                status(CryptoSignature.UnknownKey(null)),
                CryptoTone.NEUTRAL,
                "Signed by an unknown key",
            ),
            Row(
                "bad signature",
                status(CryptoSignature.Bad(fpr)),
                CryptoTone.ERROR,
                "The signature doesn't match: the message may have been changed",
            ),
            Row("key expired", status(CryptoSignature.KeyExpired(fpr)), CryptoTone.WARNING, "had expired"),
            Row("key revoked", status(CryptoSignature.KeyRevoked(fpr)), CryptoTone.WARNING, "was revoked"),
            Row("signature expired", status(CryptoSignature.Expired(fpr)), CryptoTone.WARNING, "has expired"),
            Row("weak hash", status(CryptoSignature.WeakHash(fpr)), CryptoTone.WARNING, "no longer safe"),
            Row("unreadable", status(CryptoSignature.Unreadable), CryptoTone.WARNING, "couldn't be read"),
            Row(
                "partial coverage, even with a valid signature on file",
                status(CryptoSignature.Valid(fpr, true), coverage = CryptoCoverage.PARTIAL),
                CryptoTone.WARNING,
                "Only part of this message is protected",
            ),
            Row(
                "partial coverage keeps the signature's own problem",
                status(CryptoSignature.KeyRevoked(fpr), coverage = CryptoCoverage.PARTIAL),
                CryptoTone.WARNING,
                "was revoked",
            ),
            Row(
                "decrypted, not signed",
                status(CryptoSignature.None),
                CryptoTone.NEUTRAL,
                "Encrypted, not signed",
            ),
        ) +
            CannotDecryptReason.entries.map {
                Row(
                    "cannot decrypt: $it",
                    status(CryptoSignature.None, encryption = CryptoEncryption.CannotDecrypt(it)),
                    CryptoTone.ERROR,
                    "This encrypted message can't be opened",
                )
            }

    @Test
    fun everyRowOfTheTruthTableHasItsToneAndTextAndOnlyTheFirstIsPositive() {
        compose.setContent {
            MailcraneTheme {
                Column {
                    rows.forEachIndexed { i, row ->
                        Box(Modifier.testTag("row-$i")) { CryptoBanner(cryptoBannerOf(row.status, sender)) }
                    }
                }
            }
        }
        rows.forEachIndexed { i, row ->
            val node =
                compose
                    .onAllNodes(hasTestTag(cryptoBannerTag(row.tone)) and hasAnyAncestor(hasTestTag("row-$i")))
                    .fetchSemanticsNodes()
                    .singleOrNull()
            requireNotNull(node) { "${row.name}: no ${row.tone} banner" }
            val spoken = node.config[SemanticsProperties.ContentDescription].single()
            assertTrue("${row.name}: \"$spoken\"", spoken.contains(row.spoken))
        }
        compose.onAllNodesWithTag(cryptoBannerTag(CryptoTone.POSITIVE)).fetchSemanticsNodes().let {
            assertEquals("the positive style is used once, for the first row", 1, it.size)
        }
    }

    @Test
    fun eachCannotDecryptReasonHasItsOwnExplanation() {
        val details =
            CannotDecryptReason.entries.map {
                cryptoBannerOf(status(CryptoSignature.None, CryptoEncryption.CannotDecrypt(it)), sender)?.detail
            }
        assertTrue(details.all { it != null })
        assertEquals(details.size, details.toSet().size)
    }

    /** #2764: only a body whose key waits for the screen lock offers Unlock. */
    @Test
    fun onlyAKeyWaitingForTheScreenLockOffersUnlock() {
        val unlockable =
            CannotDecryptReason.entries.filter {
                cryptoBannerOf(status(CryptoSignature.None, CryptoEncryption.CannotDecrypt(it)), sender)!!.unlockable
            }
        assertEquals(listOf(CannotDecryptReason.AUTHENTICATION_REQUIRED), unlockable)
        assertFalse(cryptoBannerOf(status(CryptoSignature.Valid(fpr, true)), sender)!!.unlockable)
    }

    /** #2764 (P8): the banner's spoken text ends with Unlock, and TalkBack's click is the button's. */
    @Test
    fun theUnlockIsSpokenWithTheBannerAndIsItsClick() {
        var unlocks = 0
        compose.setContent {
            MailcraneTheme {
                Column {
                    Box(Modifier.testTag("locked")) {
                        CryptoBanner(
                            cryptoBannerOf(
                                status(
                                    CryptoSignature.None,
                                    CryptoEncryption.CannotDecrypt(CannotDecryptReason.AUTHENTICATION_REQUIRED),
                                ),
                                sender,
                            ),
                            onUnlock = { unlocks++ },
                        )
                    }
                    Box(Modifier.testTag("other")) {
                        CryptoBanner(
                            cryptoBannerOf(
                                status(
                                    CryptoSignature.None,
                                    CryptoEncryption.CannotDecrypt(CannotDecryptReason.NO_SECRET_KEY),
                                ),
                                sender,
                            ),
                            onUnlock = { unlocks++ },
                        )
                    }
                }
            }
        }
        val unlockLabel =
            ApplicationProvider.getApplicationContext<Application>().getString(R.string.pgp_unlock_action)
        val locked =
            compose.onNode(hasTestTag(cryptoBannerTag(CryptoTone.ERROR)) and hasAnyAncestor(hasTestTag("locked")))
        val spoken =
            locked
                .fetchSemanticsNode()
                .config[SemanticsProperties.ContentDescription]
                .single()
        assertTrue(spoken, spoken.endsWith(". $unlockLabel"))
        assertEquals(unlockLabel, locked.fetchSemanticsNode().config[SemanticsActions.OnClick].label)
        locked.performSemanticsAction(SemanticsActions.OnClick)
        assertEquals(1, unlocks)
        val other =
            compose
                .onNode(hasTestTag(cryptoBannerTag(CryptoTone.ERROR)) and hasAnyAncestor(hasTestTag("other")))
                .fetchSemanticsNode()
        assertFalse(other.config[SemanticsProperties.ContentDescription].single().endsWith(unlockLabel))
        assertFalse(SemanticsActions.OnClick in other.config)
    }

    @Test
    fun aPlainMessageHasNoBanner() {
        assertNull(cryptoBannerOf(null, sender))
        assertNull(cryptoBannerOf(status(CryptoSignature.None, encryption = CryptoEncryption.None), sender))
    }

    @Test
    fun fingerprintsAreGroupedByFourAndReadOneGroupAtATime() {
        assertEquals("0123 4567 89AB CDEF", groupedFingerprint("0123456789abcdef"))
        assertEquals("89AB CDEF 0123 4567", shortFingerprint(fpr))
        assertEquals("89AB, CDEF, 0123, 4567", spokenFingerprint("89ABCDEF01234567"))
        compose.setContent {
            MailcraneTheme {
                CryptoBanner(
                    cryptoBannerOf(status(CryptoSignature.Valid(fpr, true)), sender),
                )
            }
        }
        val spoken =
            compose
                .onAllNodesWithTag(cryptoBannerTag(CryptoTone.POSITIVE))
                .fetchSemanticsNodes()
                .single()
                .config[SemanticsProperties.ContentDescription]
                .single()
        assertTrue(spoken, spoken.endsWith("Key 89AB, CDEF, 0123, 4567"))
    }

    /** #2032 self-review: a v6 key's id is the first 64 bits of its fingerprint (RFC 9580 §5.5.4.3), not the last. */
    @Test
    fun aV6KeysIdIsTheStartOfItsFingerprint() {
        val v6 = "CB186C4F0609A697E4D52DFA6C722B0C1F1E27C18A56708F6525EC27BAD9ACC9"
        assertEquals("CB18 6C4F 0609 A697", shortFingerprint(v6))
        assertEquals("non-hex is left out", "0123 4567", groupedFingerprint("01 23-45:67ZZ１"))
    }

    /** #2032 self-review: no From address, so there's no address to name. */
    @Test
    fun aKeyNotOnFileWithNoSenderNamesNoAddress() {
        val model = cryptoBannerOf(status(CryptoSignature.Valid(fpr, false)), " ")!!
        assertEquals(CryptoTone.WARNING, model.tone)
        assertEquals(R.string.pgp_banner_not_on_file_no_sender, model.title)
        assertNull(model.titleArg)
    }

    /**
     * #2702: a key is checked against the whole From address, so the banner names `cryptoSender`, never the real
     * domain the reader shows for one that claims another organisation. The core leaves it blank for such an address
     * (#2861 review), so even a key on file for the claim gets no name and no green shield.
     */
    @Test
    fun theBannerNamesTheAddressTheKeyWasCheckedAgainst() {
        val claim =
            message(
                MessageAddress("", "attacker.example"),
                cryptoSender = "",
                crypto = status(CryptoSignature.Valid(fpr, true)),
            )
        val model = cryptoBannerFor(claim)!!
        assertEquals(CryptoTone.NEUTRAL, model.tone)
        assertEquals(R.string.pgp_banner_encrypted_signed_no_sender, model.title)
        assertNull(model.titleArg)
        // An ordinary sender reads as before.
        val plain =
            cryptoBannerFor(
                message(
                    MessageAddress("", sender),
                    cryptoSender = " $sender ",
                    crypto = status(CryptoSignature.Valid(fpr, true)),
                ),
            )!!
        assertEquals(R.string.pgp_banner_encrypted_signed, plain.title)
        assertEquals(sender, plain.titleArg)
        assertEquals(CryptoTone.POSITIVE, plain.tone)
    }

    /** #2702: a valid signature with no address to name says so in a title without a name, never "Signed by ". */
    @Test
    fun aValidSignatureWithNoSenderNamesNoAddress() {
        for (blank in listOf("", "  ")) {
            val signed =
                cryptoBannerOf(status(CryptoSignature.Valid(fpr, true), encryption = CryptoEncryption.None), blank)!!
            assertEquals(R.string.pgp_banner_signed_no_sender, signed.title)
            assertNull(signed.titleArg)
            val encrypted = cryptoBannerOf(status(CryptoSignature.Valid(fpr, true)), blank)!!
            // Never positive for a sender the reader hides (#2861 review).
            assertEquals(CryptoTone.NEUTRAL, encrypted.tone)
            assertEquals(R.string.pgp_banner_encrypted_signed_no_sender, encrypted.title)
            assertNull(encrypted.titleArg)
            assertEquals(
                R.string.pgp_banner_not_on_file_no_sender,
                cryptoBannerOf(status(CryptoSignature.Valid(fpr, false)), blank)!!.title,
            )
        }
    }

    private fun message(
        from: MessageAddress,
        cryptoSender: String,
        crypto: CryptoStatus,
    ) = MessageDetail(
        priority = Priority.NORMAL,
        id = 1,
        folderId = 1,
        from = from,
        to = emptyList(),
        cc = emptyList(),
        date = 0,
        subject = "Hi",
        isSeen = true,
        isFlagged = false,
        body = MessageBody.Plain("Hi"),
        attachments = emptyList(),
        crypto = crypto,
        cryptoSender = cryptoSender,
    )

    /** #2032 self-review: a changed message that was encrypted still says it was. */
    @Test
    fun aBadSignatureOnAnEncryptedMessageSaysItWasEncrypted() {
        assertEquals(
            R.string.pgp_banner_was_encrypted,
            cryptoBannerOf(status(CryptoSignature.Bad(fpr)), sender)!!.detail,
        )
        assertNull(
            cryptoBannerOf(status(CryptoSignature.Bad(fpr), encryption = CryptoEncryption.None), sender)!!.detail,
        )
    }

    @Test
    fun theFlagIsOffInEveryBuild() {
        assertFalse(BuildConfig.CRYPTO_UI)
    }

    /** #2032 review: a key not on file, or a bad signature, is compared in full; other states keep the key id. */
    @Test
    fun aProblemShowsTheWholeFingerprintAndOtherStatesTheKeyId() {
        val shown =
            listOf(
                status(CryptoSignature.Valid(fpr, true)),
                status(CryptoSignature.Valid(fpr, true), encryption = CryptoEncryption.None),
                status(CryptoSignature.Valid(fpr, false)),
                status(CryptoSignature.Bad(fpr)),
            )
        compose.setContent {
            MailcraneTheme {
                Column {
                    shown.forEachIndexed { i, s ->
                        Box(Modifier.testTag("row-$i")) { CryptoBanner(cryptoBannerOf(s, sender)) }
                    }
                }
            }
        }
        val spoken =
            listOf(CryptoTone.POSITIVE, CryptoTone.NEUTRAL, CryptoTone.WARNING, CryptoTone.ERROR).mapIndexed {
                i,
                tone,
                ->
                compose
                    .onAllNodes(hasTestTag(cryptoBannerTag(tone)) and hasAnyAncestor(hasTestTag("row-$i")))
                    .fetchSemanticsNodes()
                    .first()
                    .config[SemanticsProperties.ContentDescription]
                    .single()
            }
        for (i in 0..1) {
            assertTrue(spoken[i], spoken[i].contains(spokenFingerprint("89ABCDEF01234567")))
            assertFalse(spoken[i], spoken[i].contains(spokenFingerprint(fpr)))
        }
        assertTrue(spoken[2], spoken[2].contains(spokenFingerprint(fpr)))
        assertTrue(spoken[3], spoken[3].contains(spokenFingerprint(fpr)))
    }

    /** #2032 review: good news and a warning keep the brand's colours, whatever the (dynamic) scheme is. */
    @Test
    fun goodNewsAndAWarningKeepTheBrandsColoursWhateverTheScheme() {
        val amber = Color(0xFFFFF1DC)
        val scheme =
            lightColorScheme(
                primaryContainer = amber,
                onPrimaryContainer = amber,
                tertiaryContainer = amber,
                onTertiaryContainer = amber,
            )
        val brand = MailcraneLightExtendedColors
        assertEquals(
            brand.successContainer to brand.onSuccessContainer,
            cryptoToneColors(CryptoTone.POSITIVE, scheme, brand),
        )
        assertEquals(
            brand.warningContainer to brand.onWarningContainer,
            cryptoToneColors(CryptoTone.WARNING, scheme, brand),
        )
    }

    /** #2032 review: an all-digit key id keeps its order in a right-to-left locale. */
    @Test
    fun aFingerprintIsAlwaysLeftToRight() {
        assertEquals("\u20660123 4567 8901 2345\u2069", fingerprintLine("0123 4567 8901 2345"))
    }
}
