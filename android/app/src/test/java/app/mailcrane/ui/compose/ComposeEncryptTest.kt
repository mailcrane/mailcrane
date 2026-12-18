package app.mailcrane.ui.compose

import android.app.Application
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.AutocryptRecommendation
import app.mailcrane.core.ComposeDraft
import app.mailcrane.core.ComposeSecurity
import app.mailcrane.core.Priority
import app.mailcrane.core.RecipientField
import app.mailcrane.core.ReplyKind
import app.mailcrane.core.SecurityScheme
import app.mailcrane.core.SendFailure
import app.mailcrane.core.SendResult
import app.mailcrane.security.CryptoUi
import app.mailcrane.settings.FakeAppSettings
import app.mailcrane.ui.ViewModelsUnderTest
import app.mailcrane.ui.theme.MailcraneTheme
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * OpenPGP in Compose (#529 part b), behind the crypto flag: the Encrypt and Sign controls map onto the draft's
 * security, the Autocrypt recommendation and a reply to encrypted mail turn encryption on, a missing key asks before
 * anything goes unencrypted, and an encrypted message says its subject isn't.
 */
@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class ComposeEncryptTest {
    @get:Rule
    val compose = createComposeRule()

    private val views = ViewModelsUnderTest()
    private val flagWas = CryptoUi.enabled
    private val main = UnconfinedTestDispatcher()

    @Before
    fun setUp() {
        Dispatchers.setMain(main)
        CryptoUi.enabled = true
    }

    @After
    fun tearDown() {
        try {
            views.clear()
        } finally {
            CryptoUi.enabled = flagWas
            Dispatchers.resetMain()
        }
    }

    private fun viewModel(
        core: ComposeViewModelTest.FakeCore,
        undoSeconds: Int = 0,
    ) = views.make(ComposeViewModel::class) { ComposeViewModel(core, FakeAppSettings(undoSendSeconds = undoSeconds)) }

    private val one = listOf(AccountSummary(1, "ann@example.org", "Ann"))

    /** Bob and Dan have keys the core recommends encrypting to; anyone else has none. */
    private fun keyed(core: ComposeViewModelTest.FakeCore) {
        val withKeys = setOf("bob@example.net", "dan@example.net")
        core.recommend = { recipients, _ ->
            if (recipients.all { it in withKeys }) AutocryptRecommendation.ENCRYPT else AutocryptRecommendation.DISABLE
        }
    }

    /** Refuses an encrypted send while the user hasn't allowed it unencrypted, as the core does for a missing key. */
    private fun missingCarolsKey(core: ComposeViewModelTest.FakeCore): MutableList<ComposeDraft> {
        val tries = mutableListOf<ComposeDraft>()
        core.outcome = {
            val draft = core.sent!!
            tries += draft
            if (draft.security?.encrypt == true && draft.security?.allowUnencrypted != true) {
                throw SendFailure.MissingKeys(listOf("carol@example.com"))
            }
            SendResult(emptyList())
        }
        return tries
    }

    @Test
    fun withTheFlagOffNothingIsAskedOrSent() {
        CryptoUi.enabled = false
        val core = ComposeViewModelTest.FakeCore()
        keyed(core)
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "bob@example.net,")
        vm.setEncrypt(true)
        vm.setSign(true)
        assertFalse(vm.state.value.encrypt)
        assertFalse(vm.state.value.sign)
        vm.send()
        assertNull(core.sent?.security)
        assertTrue(core.recommendationsAsked.isEmpty())
    }

    @Test
    fun withTheFlagOffAReplyToEncryptedMailIsSentAsBefore() {
        CryptoUi.enabled = false
        val core = ComposeViewModelTest.FakeCore()
        core.replySecurity = ComposeSecurity(false, true, false, SecurityScheme.OPEN_PGP)
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        assertFalse(vm.state.value.encrypt)
        vm.send()
        assertNull(core.sent?.security)
    }

    @Test
    fun theTogglesAreTheSecuritySent() {
        val core = ComposeViewModelTest.FakeCore()
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "bob@example.net,")
        vm.setEncrypt(true)
        vm.setSign(true)
        assertTrue(vm.state.value.edited)
        vm.send()
        assertEquals(
            ComposeSecurity(sign = true, encrypt = true, allowUnencrypted = false, scheme = null),
            core.sent?.security,
        )
    }

    @Test
    fun noChoiceSendsNoSecurity() {
        val core = ComposeViewModelTest.FakeCore()
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "bob@example.net,")
        vm.send()
        assertNull(core.sent?.security)
    }

    @Test
    fun signOnlyIsSentSignedAndUnencrypted() {
        val core = ComposeViewModelTest.FakeCore()
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "bob@example.net,")
        vm.setSign(true)
        vm.send()
        assertEquals(
            ComposeSecurity(sign = true, encrypt = false, allowUnencrypted = false, scheme = null),
            core.sent?.security,
        )
    }

    @Test
    fun theChoiceIsKeptWithTheDraftAndComesBackWithIt() {
        val core = ComposeViewModelTest.FakeCore()
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "bob@example.net,")
        vm.setEncrypt(true)
        vm.requestClose()
        val saved = core.drafts.entries.single()
        assertEquals(true, saved.value.security?.encrypt)
        assertEquals(false, saved.value.security?.allowUnencrypted)
        // Reopened, it is still encrypted, and a recommendation doesn't change what the draft says.
        core.recommend = { _, _ -> AutocryptRecommendation.DISABLE }
        val again = viewModel(core)
        again.start(1, draft = DraftRequest(draftId = saved.key))
        assertTrue(again.state.value.encrypt)
        assertFalse(again.state.value.edited)
        again.send()
        assertEquals(true, core.sent?.security?.encrypt)
    }

    @Test
    fun aDraftSavedBeforeAnyChoiceFollowsTheRecommendationWhenReopened() {
        val core = ComposeViewModelTest.FakeCore()
        val vm = viewModel(core).apply { start(1) }
        vm.onSubjectChange("Hello")
        vm.requestClose()
        val saved = core.drafts.entries.single()
        assertNull(saved.value.security)
        keyed(core)
        val again = viewModel(core)
        again.start(1, draft = DraftRequest(draftId = saved.key))
        again.onRecipientInput(RecipientField.TO, "bob@example.net,")
        assertTrue(again.state.value.encrypt)
    }

    @Test
    fun aReopenedEncryptedReplyDraftStillAsksBeforeGoingPlain() {
        val core = ComposeViewModelTest.FakeCore()
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "ana@example.net,")
        vm.setEncrypt(true)
        vm.requestClose()
        val saved = core.drafts.entries.single()
        // As a reply to encrypted mail comes back from a draft, or from Undo.
        core.drafts[saved.key] = saved.value.copy(inReplyTo = "m2@example.net")
        val again = viewModel(core)
        again.start(1, draft = DraftRequest(draftId = saved.key))
        again.setEncrypt(false)
        assertTrue(again.state.value.confirmingPlainReply)
        assertTrue(again.state.value.encrypt)
    }

    @Test
    fun aRecommendationThatCantBeReadChangesNothing() {
        val core = ComposeViewModelTest.FakeCore()
        core.recommend = { _, _ -> throw IllegalStateException("core") }
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "bob@example.net,")
        assertNull(vm.state.value.encryptionAdvice)
        assertFalse(vm.state.value.encrypt)
    }

    @Test
    fun aFailedRecommendationSendsNothingAndSaysSoUntilItCanBeRead() {
        val core = ComposeViewModelTest.FakeCore()
        var failing = true
        core.recommend = { _, _ ->
            if (failing) throw IllegalStateException("core")
            AutocryptRecommendation.ENCRYPT
        }
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "bob@example.net,")
        // A read that failed is no advice (#529 review): Send doesn't go plain, and says so at once.
        vm.send()
        assertNull(core.sent)
        assertEquals(ComposeError.KEYS_NOT_CHECKED, vm.state.value.error)
        assertFalse(vm.state.value.checkingKeys)
        // Send again reads it again: once it can be read, the message goes as advised.
        failing = false
        vm.dismissError()
        vm.send()
        assertTrue(vm.state.value.encrypt)
        assertEquals(true, core.sent?.security?.encrypt)
        assertEquals(1, core.sentCount)
    }

    @Test
    fun aReopenedSignOnlyDraftStillFollowsAnEncryptRecommendation() {
        val core = ComposeViewModelTest.FakeCore()
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "bob@example.net,")
        vm.setSign(true)
        vm.requestClose()
        val saved = core.drafts.entries.single()
        assertEquals(ComposeSecurity(true, false, false, null), saved.value.security)
        // Signed only, the draft doesn't say whether Encrypt was turned off (#529 review): it follows the advice.
        keyed(core)
        val again = viewModel(core)
        again.start(1, draft = DraftRequest(draftId = saved.key))
        assertTrue(again.state.value.sign)
        assertTrue(again.state.value.encrypt)
        again.send()
        assertEquals(true, core.sent?.security?.encrypt)
        assertEquals(true, core.sent?.security?.sign)
    }

    @Test
    fun noRecipientIsBlamedWhenNoneHasAKey() {
        // As when the account has no key of its own: every answer is Disable.
        val core = ComposeViewModelTest.FakeCore()
        core.recommend = { _, _ -> AutocryptRecommendation.DISABLE }
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "bob@example.net,")
        assertEquals(AutocryptRecommendation.DISABLE, vm.state.value.encryptionAdvice)
        assertTrue(
            vm.state.value.recipientKeys
                .isEmpty(),
        )
        assertTrue(
            vm.state.value.recipientsWithoutKey
                .isEmpty(),
        )
    }

    @Test
    fun aPrefillClosesTheLastMessagesQuestions() {
        val core = ComposeViewModelTest.FakeCore()
        missingCarolsKey(core)
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "carol@example.com,")
        vm.setEncrypt(true)
        vm.send()
        assertTrue(vm.state.value.missingKeys != null)
        vm.start(1, prefill = ComposePrefill(to = "bob@example.net", subject = "Hello"))
        assertNull(vm.state.value.missingKeys)
        assertFalse(vm.state.value.confirmingPlainReply)
    }

    @Test
    fun anEncryptRecommendationStaysOnWhenARecipientWithoutAKeyIsAdded() {
        val core = ComposeViewModelTest.FakeCore()
        keyed(core)
        val tries = missingCarolsKey(core)
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "bob@example.net,")
        assertEquals(AutocryptRecommendation.ENCRYPT, vm.state.value.encryptionAdvice)
        assertTrue(vm.state.value.encrypt)
        // On by the recommendation, it is no edit of the user's: what [edited] compares with moves with it. (The
        // recipient typed is an edit, so [edited] itself is true here.)
        assertTrue(vm.state.value.filled.encrypt)
        // A recipient with no key never turns it off unseen (#529 review): Send asks, and Cancel is the default.
        vm.onRecipientInput(RecipientField.TO, "carol@example.com,")
        assertEquals(AutocryptRecommendation.DISABLE, vm.state.value.encryptionAdvice)
        assertTrue(vm.state.value.encrypt)
        vm.send()
        assertEquals(MissingKeysPrompt(listOf("carol@example.com")), vm.state.value.missingKeys)
        assertEquals(true, tries.single().security?.encrypt)
        assertEquals(false, tries.single().security?.allowUnencrypted)
        assertNull(vm.state.value.result)
    }

    @Test
    fun recipientsWithoutAKeyAreNamedOnlyWhenSomeOthersHaveOne() {
        val core = ComposeViewModelTest.FakeCore()
        keyed(core)
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "bob@example.net,carol@example.com,")
        assertEquals(AutocryptRecommendation.ENCRYPT, vm.state.value.recipientKeys["bob@example.net"])
        assertEquals(AutocryptRecommendation.DISABLE, vm.state.value.recipientKeys["carol@example.com"])
        assertEquals(listOf("carol@example.com"), vm.state.value.recipientsWithoutKey)
        // A lone recipient with no key reads as every answer Disable, as an account with no key of its own does:
        // the advice stays general, and the missing-keys dialog names them at send.
        val alone = viewModel(core).apply { start(1) }
        alone.onRecipientInput(RecipientField.TO, "carol@example.com,")
        assertEquals(AutocryptRecommendation.DISABLE, alone.state.value.encryptionAdvice)
        assertTrue(
            alone.state.value.recipientsWithoutKey
                .isEmpty(),
        )
    }

    @Test
    fun aPrefillWithTheSameRecipientsReadsTheAdviceAgain() {
        val core = ComposeViewModelTest.FakeCore()
        core.recommend = { _, _ -> AutocryptRecommendation.DISABLE }
        val vm = viewModel(core).apply { start(1) }
        vm.start(1, prefill = ComposePrefill(to = "bob@example.net", subject = "One"))
        assertEquals(AutocryptRecommendation.DISABLE, vm.state.value.encryptionAdvice)
        // Bob's key arrived since: the next message to him reads it, not the last message's advice.
        keyed(core)
        vm.start(1, prefill = ComposePrefill(to = "bob@example.net", subject = "Two"))
        assertEquals(AutocryptRecommendation.ENCRYPT, vm.state.value.encryptionAdvice)
        assertTrue(vm.state.value.encrypt)
    }

    @Test
    fun aDeliberateOffIsSavedAndKeptWhenReopened() {
        val core = ComposeViewModelTest.FakeCore()
        keyed(core)
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "bob@example.net,")
        assertTrue(vm.state.value.encrypt)
        vm.setEncrypt(false)
        vm.requestClose()
        val saved = core.drafts.entries.single()
        // Off is saved as off, not as no choice.
        assertEquals(ComposeSecurity(false, false, false, null), saved.value.security)
        val again = viewModel(core)
        again.start(1, draft = DraftRequest(draftId = saved.key))
        assertEquals(AutocryptRecommendation.ENCRYPT, again.state.value.encryptionAdvice)
        assertFalse(again.state.value.encrypt)
        again.send()
        assertEquals(false, core.sent?.security?.encrypt)
    }

    @Test
    fun sendWaitsForTheAdviceOfARecipientStillBeingTyped() {
        val core = ComposeViewModelTest.FakeCore()
        val answer = CompletableDeferred<Unit>()
        core.recommend = { _, _ ->
            answer.await()
            AutocryptRecommendation.ENCRYPT
        }
        val vm = viewModel(core).apply { start(1) }
        // Not yet a chip: Send makes it one, and its advice isn't in.
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.send()
        assertNull(core.sent)
        // Neither Send nor Schedule goes while it waits.
        assertTrue(vm.state.value.checkingKeys)
        assertFalse(vm.state.value.canSend)
        vm.schedule(1_900_000_000)
        assertTrue(core.scheduled.isEmpty())
        answer.complete(Unit)
        assertFalse(vm.state.value.checkingKeys)
        assertTrue(vm.state.value.encrypt)
        assertEquals(true, core.sent?.security?.encrypt)
        assertEquals(1, core.sentCount)
    }

    @Test
    fun closingWhileSendWaitsForTheAdviceSendsNothing() {
        val core = ComposeViewModelTest.FakeCore()
        val answer = CompletableDeferred<Unit>()
        core.recommend = { _, _ ->
            answer.await()
            AutocryptRecommendation.ENCRYPT
        }
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.send()
        vm.requestClose()
        answer.complete(Unit)
        assertNull(core.sent)
        assertEquals(0, core.sentCount)
    }

    @Test
    fun discardingWhileSendWaitsForTheAdviceSendsNothing() {
        val core = ComposeViewModelTest.FakeCore()
        val answer = CompletableDeferred<Unit>()
        core.recommend = { _, _ ->
            answer.await()
            AutocryptRecommendation.ENCRYPT
        }
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.onSubjectChange("Hello")
        vm.send()
        // The Discard question is open when the advice comes: the waiting send is dropped.
        vm.requestDiscard()
        assertTrue(vm.state.value.confirmingDiscard)
        answer.complete(Unit)
        assertNull(core.sent)
        assertFalse(vm.state.value.checkingKeys)
    }

    @Test
    fun aRecipientAddedWhileSendWaitsIsInTheAdviceItWaitsFor() {
        val core = ComposeViewModelTest.FakeCore()
        val answer = CompletableDeferred<Unit>()
        core.recommend = { recipients, _ ->
            answer.await()
            if (recipients.all { it == "bob@example.net" || it == "dan@example.net" }) {
                AutocryptRecommendation.ENCRYPT
            } else {
                AutocryptRecommendation.DISABLE
            }
        }
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.send()
        vm.onRecipientInput(RecipientField.CC, "dan@example.net,")
        answer.complete(Unit)
        assertEquals(listOf("dan@example.net"), core.sent?.cc)
        assertTrue(listOf("bob@example.net", "dan@example.net") to false in core.recommendationsAsked)
        assertEquals(true, core.sent?.security?.encrypt)
    }

    @Test
    fun aReopenedReplyDraftIsNotAdvisedAsAReplyToEncryptedMail() {
        val core = ComposeViewModelTest.FakeCore()
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "ana@example.net,")
        vm.setEncrypt(true)
        vm.requestClose()
        val saved = core.drafts.entries.single()
        core.drafts[saved.key] = saved.value.copy(inReplyTo = "m2@example.net")
        core.recommendationsAsked.clear()
        val again = viewModel(core)
        again.start(1, draft = DraftRequest(draftId = saved.key))
        // It still asks before going plain, but it doesn't claim the original was encrypted, nor ask the core as if.
        assertTrue(again.state.value.replyToEncrypted)
        assertFalse(again.state.value.originalEncrypted)
        assertTrue(core.recommendationsAsked.isNotEmpty())
        assertTrue(core.recommendationsAsked.none { it.second })
    }

    @Test
    fun adviceThatNeverComesSendsNothingAndSaysSo() {
        val core = ComposeViewModelTest.FakeCore()
        core.recommend = { _, _ -> CompletableDeferred<AutocryptRecommendation?>().await() }
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.send()
        main.scheduler.advanceTimeBy(ComposeViewModel.ADVICE_WAIT_MS + 1)
        main.scheduler.runCurrent()
        assertNull(core.sent)
        assertEquals(ComposeError.KEYS_NOT_CHECKED, vm.state.value.error)
        assertFalse(vm.state.value.checkingKeys)
    }

    @Test
    fun aReopenedEncryptedForwardDraftStillAsksBeforeGoingPlain() {
        val core = ComposeViewModelTest.FakeCore()
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "ana@example.net,")
        vm.setEncrypt(true)
        vm.requestClose()
        val saved = core.drafts.entries.single()
        // A forward has no In-Reply-To, but it carries the original's References.
        core.drafts[saved.key] = saved.value.copy(inReplyTo = null, references = listOf("m2@example.net"))
        val again = viewModel(core)
        again.start(1, draft = DraftRequest(draftId = saved.key))
        again.setEncrypt(false)
        assertTrue(again.state.value.confirmingPlainReply)
        assertTrue(again.state.value.encrypt)
    }

    @Test
    fun anSmimeReplyGetsNoOpenPgpRecommendation() {
        val core = ComposeViewModelTest.FakeCore()
        core.recommend = { _, _ -> AutocryptRecommendation.ENCRYPT }
        core.replySecurity = ComposeSecurity(true, false, false, SecurityScheme.SMIME)
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        assertFalse(vm.state.value.encrypt)
        assertNull(vm.state.value.encryptionAdvice)
        assertTrue(
            vm.state.value.recipientKeys
                .isEmpty(),
        )
        assertTrue(core.recommendationsAsked.isEmpty())
    }

    @Test
    fun theUsersChoiceStaysWhateverTheRecommendation() {
        val core = ComposeViewModelTest.FakeCore()
        keyed(core)
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "bob@example.net,")
        assertTrue(vm.state.value.encrypt)
        vm.setEncrypt(false)
        vm.onRecipientInput(RecipientField.CC, "dan@example.net,")
        assertFalse(vm.state.value.encrypt)
        vm.send()
        assertEquals(false, core.sent?.security?.encrypt)
    }

    @Test
    fun aReplyToEncryptedMailStartsEncrypted() {
        val core = ComposeViewModelTest.FakeCore()
        core.replySecurity = ComposeSecurity(false, true, false, SecurityScheme.OPEN_PGP)
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        assertTrue(vm.state.value.encrypt)
        assertTrue(vm.state.value.replyToEncrypted)
        assertFalse(vm.state.value.edited)
        // The recommendation is asked as for a reply to encrypted mail.
        assertTrue(listOf("ana@example.net") to true in core.recommendationsAsked)
        vm.send()
        assertEquals(
            ComposeSecurity(sign = false, encrypt = true, allowUnencrypted = false, scheme = SecurityScheme.OPEN_PGP),
            core.sent?.security,
        )
    }

    @Test
    fun aPlainReplyStartsUnencrypted() {
        val core = ComposeViewModelTest.FakeCore()
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        assertFalse(vm.state.value.encrypt)
        assertFalse(vm.state.value.replyToEncrypted)
    }

    @Test
    fun turningEncryptionOffOnAReplyToEncryptedMailAsksFirst() {
        val core = ComposeViewModelTest.FakeCore()
        core.replySecurity = ComposeSecurity(false, true, false, SecurityScheme.OPEN_PGP)
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        vm.setEncrypt(false)
        assertTrue(vm.state.value.confirmingPlainReply)
        assertTrue(vm.state.value.encrypt)
        vm.keepEncrypted()
        assertFalse(vm.state.value.confirmingPlainReply)
        assertTrue(vm.state.value.encrypt)
        vm.setEncrypt(false)
        vm.confirmPlainReply()
        assertFalse(vm.state.value.confirmingPlainReply)
        assertFalse(vm.state.value.encrypt)
        assertTrue(vm.state.value.edited)
    }

    @Test
    fun aMissingKeyAsksAndSendUnencryptedSendsItAgainAllowingThat() {
        val core = ComposeViewModelTest.FakeCore()
        val tries = missingCarolsKey(core)
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "carol@example.com,")
        vm.setEncrypt(true)
        vm.send()
        val asked = vm.state.value
        assertEquals(listOf("carol@example.com"), asked.missingKeys?.addresses)
        // Asked in its dialog, not a banner; nothing has gone.
        assertNull(asked.error)
        assertNull(asked.result)
        assertFalse(asked.sending)
        vm.sendUnencrypted()
        assertNull(vm.state.value.missingKeys)
        assertEquals(2, tries.size)
        assertEquals(ComposeSecurity(false, true, true, null), tries.last().security)
        assertEquals(ComposeResult.Sent(emptyList()), vm.state.value.result)
    }

    @Test
    fun cancellingTheMissingKeyQuestionSendsNothing() {
        val core = ComposeViewModelTest.FakeCore()
        val tries = missingCarolsKey(core)
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "carol@example.com,")
        vm.setEncrypt(true)
        vm.send()
        vm.cancelMissingKeys()
        assertNull(vm.state.value.missingKeys)
        assertNull(vm.state.value.result)
        assertEquals(1, tries.size)
        // Still encrypted, still on screen, kept as a draft on close.
        assertTrue(vm.state.value.encrypt)
        vm.requestClose()
        assertEquals(
            true,
            core.drafts.values
                .single()
                .security
                ?.encrypt,
        )
    }

    @Test
    fun aMissingKeyOnAScheduledSendSchedulesItAgainUnencrypted() {
        val core = ComposeViewModelTest.FakeCore()
        core.onSchedule = { draft ->
            if (draft.security?.allowUnencrypted != true) throw SendFailure.MissingKeys(listOf("carol@example.com"))
        }
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "carol@example.com,")
        vm.setEncrypt(true)
        vm.schedule(1_900_000_000)
        assertEquals(
            1_900_000_000L,
            vm.state.value.missingKeys
                ?.sendAt,
        )
        vm.sendUnencrypted()
        assertEquals(
            true,
            core.scheduled
                .single()
                .first.security
                ?.allowUnencrypted,
        )
        assertEquals(1_900_000_000L, core.scheduled.single().second)
        assertEquals(ComposeResult.Scheduled(1_900_000_000), vm.state.value.result)
    }

    @Test
    fun theNextMessageStartsWithNothingChosen() {
        val core = ComposeViewModelTest.FakeCore()
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "bob@example.net,")
        vm.setEncrypt(true)
        vm.setSign(true)
        vm.reset()
        assertFalse(vm.state.value.encrypt)
        assertFalse(vm.state.value.sign)
        vm.start(1, prefill = ComposePrefill(to = "bob@example.net", subject = "Hello"))
        assertFalse(vm.state.value.encrypt)
        assertEquals(Priority.NORMAL, vm.state.value.priority)
    }

    @Test
    fun theScreenShowsTheControlsAndTheSubjectNote() {
        val toggled = mutableListOf<String>()
        compose.setContent {
            MailcraneTheme {
                ComposeContent(
                    ComposeUiState(
                        accounts = one,
                        fromAccountId = 1,
                        encrypt = true,
                        encryptionAdvice = AutocryptRecommendation.ENCRYPT,
                    ),
                    ComposeActions(onEncrypt = { toggled += "encrypt $it" }, onSign = { toggled += "sign $it" }),
                )
            }
        }
        compose.onNodeWithText("The subject isn't encrypted.").assertExists()
        compose.onNodeWithTag("compose-encrypt").performClick()
        compose.onNodeWithTag("compose-sign").performClick()
        assertEquals(listOf("encrypt false", "sign true"), toggled)
    }

    @Test
    fun eachChipSaysWhetherItsRecipientHasAKey() {
        val chips =
            RecipientFieldState(
                chips =
                    listOf(
                        RecipientChip("bob@example.net", "", "bob@example.net", null),
                        RecipientChip("carol@example.com", "", "carol@example.com", null),
                    ),
            )
        compose.setContent {
            MailcraneTheme {
                ComposeContent(
                    ComposeUiState(
                        accounts = one,
                        fromAccountId = 1,
                        to = chips,
                        encryptionAdvice = AutocryptRecommendation.DISABLE,
                        recipientKeys =
                            mapOf(
                                "bob@example.net" to AutocryptRecommendation.ENCRYPT,
                                "carol@example.com" to AutocryptRecommendation.DISABLE,
                            ),
                    ),
                    ComposeActions(),
                )
            }
        }
        compose.onNodeWithContentDescription("bob@example.net, has a key").assertExists()
        compose.onNodeWithContentDescription("carol@example.com, no key").assertExists()
        compose.onAllNodesWithTag("compose-chip-key", useUnmergedTree = true).assertCountEquals(1)
        // The advice names who has none, with the subject note absent while it isn't encrypted.
        compose.onNodeWithTag("compose-encrypt-advice").assertTextContains("carol@example.com", substring = true)
        compose.onNodeWithTag("compose-subject-note").assertDoesNotExist()
    }

    @Test
    fun withTheFlagOffTheScreenHasNoControls() {
        CryptoUi.enabled = false
        compose.setContent {
            MailcraneTheme {
                ComposeContent(ComposeUiState(accounts = one, fromAccountId = 1), ComposeActions())
            }
        }
        compose.onNodeWithTag("compose-encrypt").assertDoesNotExist()
        compose.onNodeWithTag("compose-sign").assertDoesNotExist()
    }

    @Test
    fun theMissingKeyDialogNamesThemAndSendsUnencryptedOnlyWhenAsked() {
        var unencrypted = 0
        var cancelled = 0
        compose.setContent {
            MailcraneTheme {
                ComposeContent(
                    ComposeUiState(
                        accounts = one,
                        fromAccountId = 1,
                        encrypt = true,
                        missingKeys = MissingKeysPrompt(listOf("carol@example.com")),
                    ),
                    ComposeActions(
                        onSendUnencrypted = { unencrypted++ },
                        onCancelMissingKeys = { cancelled++ },
                    ),
                )
            }
        }
        compose.onNodeWithText("carol@example.com", substring = true).assertExists()
        compose.onNodeWithText("Cancel").performClick()
        assertEquals(1, cancelled)
        assertEquals(0, unencrypted)
        compose.onNodeWithText("Send unencrypted").performClick()
        assertEquals(1, unencrypted)
    }
}
