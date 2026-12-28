package app.mailcrane.ui.compose

import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.contacts.DeviceContacts
import app.mailcrane.contacts.RecipientSuggestion
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.AutocryptRecommendation
import app.mailcrane.core.ComposeAttachment
import app.mailcrane.core.ComposeCore
import app.mailcrane.core.ComposeDraft
import app.mailcrane.core.ComposeIdentity
import app.mailcrane.core.ComposeSecurity
import app.mailcrane.core.ContactSuggestion
import app.mailcrane.core.DraftFailure
import app.mailcrane.core.DraftKind
import app.mailcrane.core.DraftSummary
import app.mailcrane.core.ForwardedFile
import app.mailcrane.core.IdentitySummary
import app.mailcrane.core.OutboxEntry
import app.mailcrane.core.Priority
import app.mailcrane.core.QueuedReason
import app.mailcrane.core.RecipientEntry
import app.mailcrane.core.RecipientError
import app.mailcrane.core.RecipientField
import app.mailcrane.core.RecipientInput
import app.mailcrane.core.RecipientProblem
import app.mailcrane.core.ReplyFailure
import app.mailcrane.core.ReplyKind
import app.mailcrane.core.RichBlock
import app.mailcrane.core.RichDoc
import app.mailcrane.core.RichSpan
import app.mailcrane.core.SendFailure
import app.mailcrane.core.SendResult
import app.mailcrane.core.UndoSendOutcome
import app.mailcrane.debug.DebugTools
import app.mailcrane.debug.NoDebugTools
import app.mailcrane.settings.FakeAppSettings
import app.mailcrane.ui.ViewModelsUnderTest
import app.mailcrane.ui.components.UndoClock
import app.mailcrane.ui.messagelist.TestUndoClock
import app.mailcrane.ui.queuedNotice
import app.mailcrane.ui.text.addressLabel
import app.mailcrane.ui.text.withoutBidiControls
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.cancel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestCoroutineScheduler
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import kotlinx.coroutines.withContext
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class ComposeViewModelTest {
    /** Splits at commas like the core does (without quotes); an entry is valid if it has one `@`. */
    internal class FakeCore(
        var accounts: List<AccountSummary> = listOf(AccountSummary(1, "ann@example.org", "Ann")),
    ) : ComposeCore {
        var onEnqueue: () -> Unit = {}
        var sent: ComposeDraft? = null
        var outcome: suspend () -> SendResult = { SendResult(emptyList()) }

        /** While set, the account list waits for it (#1981 self-review). */
        var accountsGate: CompletableDeferred<Unit>? = null

        override suspend fun listAccounts(): List<AccountSummary> {
            // The list as it was when asked, as a real read that takes a while would give it.
            val asked = accounts
            accountsGate?.await()
            return asked
        }

        var contacts: List<ContactSuggestion> = emptyList()

        /** Whether [parseRecipients] gives the name before a `<...>` address, as the core does (#2273). */
        var names = false

        override suspend fun suggestContacts(
            accountId: Long?,
            prefix: String,
            limit: Int,
        ): List<ContactSuggestion> = contacts.filter { it.email.startsWith(prefix) || it.name.startsWith(prefix, true) }

        override fun parseRecipients(
            text: String,
            whole: Boolean,
        ): RecipientInput {
            val parts = text.split(',')
            val done = if (whole) parts else parts.dropLast(1)
            val entries =
                done.map { it.trim() }.filter { it.isNotEmpty() }.map {
                    // Only the address is checked: a name may hold an '@' (#2273).
                    val address = if ('<' in it) it.substringAfter('<').substringBefore('>') else it
                    val ok = address.count { c -> c == '@' } == 1 && !address.startsWith('@') && !address.endsWith('@')
                    RecipientEntry(
                        text = it,
                        name = if (names && '<' in it) it.substringBefore('<').trim().trim('"') else "",
                        // The address inside <...>, as the core gives it.
                        email = if (ok) it.substringAfter('<').substringBefore('>') else "",
                        problem = if (ok) null else RecipientProblem.MISSING_AT,
                    )
                }
            return RecipientInput(entries, if (whole) "" else parts.last().trimStart())
        }

        override suspend fun send(draft: ComposeDraft): SendResult {
            sent = draft
            sentCount++
            return outcome()
        }

        /** How many sends reached the core (#529): a second tap must not send twice. */
        var sentCount = 0

        var replies = 0
        var replyFailure: ReplyFailure? = null

        /** When set, a draft or reply load waits for it, as a slow one would (#435). */
        var loadGate: CompletableDeferred<Unit>? = null
        var signatures = mapOf<Long, String>()

        /** The quote header the last signature swap was given (#449). */
        var lastQuoteHeader: String? = null

        /** A signature lookup for an account in here waits for its gate, as a slow one would (#449). */
        val signatureGates = mutableMapOf<Long, CompletableDeferred<Unit>>()

        /** When set, reading a signature throws it. */
        var signatureFailure: Exception? = null
        val drafts = mutableMapOf<Long, ComposeDraft>()
        val deleted = mutableListOf<Long>()
        var nextDraftId = 100L

        /** The accounts whose drafts were sent to the server at once (#1471), in order. */
        val uploadsSoon = mutableListOf<Long>()

        override fun uploadDraftsSoon(accountId: Long) {
            uploadsSoon += accountId
        }

        /** Every save asked for (#1989), with the draft it named, in order. */
        val saves = mutableListOf<Pair<Long?, ComposeDraft>>()

        override suspend fun saveDraft(
            draftId: Long?,
            draft: ComposeDraft,
        ): Long {
            saves += draftId to draft
            // A draft that's gone can't be saved again, as in the core.
            if (draftId != null && draftId !in drafts) throw DraftFailure.NotFound()
            // Saved with another account, it moves as the core's does (#1254): a new draft, the old one gone.
            val moving = draftId != null && drafts[draftId]?.let { it.accountId != draft.accountId } == true
            val id = if (draftId == null || moving) nextDraftId++ else draftId
            if (moving) drafts.remove(draftId)
            drafts[id] = draft
            return id
        }

        override suspend fun getDraft(draftId: Long): ComposeDraft {
            loadGate?.await()
            return drafts[draftId] ?: throw DraftFailure.NotFound()
        }

        override suspend fun openDraft(messageId: Long): Long {
            drafts[7] =
                ComposeDraft(
                    1,
                    listOf("bob@example.net"),
                    emptyList(),
                    listOf("carol@example.com"),
                    "Old",
                    "Body",
                    priority = Priority.NORMAL,
                )
            return 7
        }

        override suspend fun deleteDraft(draftId: Long) {
            deleted += draftId
            drafts.remove(draftId)
        }

        var draftSummaries: List<DraftSummary> = emptyList()

        /** When set, reading the drafts fails, as an unreadable database would (#792). */
        var draftsFailure: DraftFailure? = null

        /** When set, reading the drafts throws it (any exception, #808 review). */
        var draftsError: Exception? = null

        override suspend fun listDrafts(accountId: Long): List<DraftSummary> {
            draftsFailure?.let { throw it }
            draftsError?.let { throw it }
            return draftSummaries
        }

        /** When set, queueing or scheduling a message waits for it, as a slow outbox would (#1997). */
        var queueGate: CompletableDeferred<Unit>? = null

        val delayed = mutableListOf<Pair<ComposeDraft, Int>>()
        val delayedFrom = mutableListOf<Long?>()

        override suspend fun enqueueWithDelay(
            draft: ComposeDraft,
            delaySeconds: Int,
            draftId: Long?,
        ): Long {
            queueGate?.await()
            onEnqueue()
            delayed += draft to delaySeconds
            delayedFrom += draftId
            return 77
        }

        override suspend fun scheduleMessage(
            draft: ComposeDraft,
            sendAt: Long,
        ): Long {
            queueGate?.await()
            onSchedule(draft)
            scheduled += draft to sendAt
            return 88
        }

        override suspend fun rescheduleOutbox(
            outboxId: Long,
            sendAt: Long,
        ) = Unit

        val scheduled = mutableListOf<Pair<ComposeDraft, Long>>()

        /** Runs before a message is scheduled; it may throw, as the core does for a missing key (#529). */
        var onSchedule: (ComposeDraft) -> Unit = {}

        override suspend fun undoSend(outboxId: Long): UndoSendOutcome = UndoSendOutcome.TooLate

        override suspend fun listOutbox(accountId: Long): List<OutboxEntry> = emptyList()

        override suspend fun retryOutbox(outboxId: Long) = Unit

        override suspend fun sendOutboxNow(outboxId: Long) = Unit

        override suspend fun deleteOutbox(outboxId: Long) = Unit

        override suspend fun editOutbox(outboxId: Long): Long = 0

        override suspend fun signatureFor(accountId: Long): String? {
            signatureGates[accountId]?.await()
            signatureFailure?.let { throw it }
            return signatures[accountId]
        }

        /** Each account's identities (#1661), as the core's list gives them. */
        var identities = mapOf<Long, List<IdentitySummary>>()

        /** The identity a new message from each account starts with (#1661). */
        var defaultIdentities = mapOf<Long, ComposeIdentity>()

        /** The identity a reply starts as (#1661), as the core picks it from the original's recipients. */
        var replyIdentity: ComposeIdentity? = null

        /** Reading identities fails (#1680 review), as a transient network error would. */
        var identitiesFail = false

        /** Reading identities waits for this (#1680 review), as a slow database read would. */
        var identitiesGate: CompletableDeferred<Unit>? = null

        override suspend fun listIdentities(accountId: Long): List<IdentitySummary> {
            identitiesGate?.await()
            if (identitiesFail) throw IllegalStateException("offline")
            return identities[accountId].orEmpty()
        }

        override suspend fun defaultIdentity(accountId: Long): ComposeIdentity? = defaultIdentities[accountId]

        // Simple stand-ins for the core's rules (tested in Rust).
        override fun applySignature(
            body: String,
            signature: String?,
            kind: DraftKind,
        ): String =
            when {
                signature.isNullOrBlank() -> body
                kind == DraftKind.NEW -> "$body\n\n-- \n$signature"
                else -> "\n\n-- \n$signature\n$body"
            }

        override fun swapSignature(
            body: String,
            old: String?,
            new: String?,
            quoteHeader: String?,
            kind: DraftKind?,
        ): String {
            lastQuoteHeader = quoteHeader
            val oldBlock = old?.let { "\n\n-- \n$it" }
            val newBlock = new?.let { "\n\n-- \n$it" }.orEmpty()
            return when {
                oldBlock == null -> if (body.isEmpty()) newBlock else body
                body.endsWith(oldBlock) -> body.removeSuffix(oldBlock) + newBlock
                else -> body
            }
        }

        override suspend fun prepareReply(
            messageId: Long,
            kind: ReplyKind,
            quoteHeader: String,
        ): ComposeDraft {
            replies++
            loadGate?.await()
            replyFailure?.let { throw it }
            return ComposeDraft(
                priority = Priority.NORMAL,
                accountId = 2,
                to = listOf("ana@example.net"),
                cc = if (kind == ReplyKind.REPLY_ALL) listOf("bob@example.com") else emptyList(),
                bcc = emptyList(),
                subject = "Re: Lunch",
                bodyText = "\n\n$quoteHeader\n> Noon?\n",
                inReplyTo = "m2@example.net",
                references = listOf("m1@example.net", "m2@example.net"),
                forwardAttachmentsOf = forwardOf.takeIf { kind == ReplyKind.FORWARD },
                identity = replyIdentity,
                security = replySecurity,
            )
        }

        /** The security the core gives a reply (#529): encrypt on for a reply to an encrypted message. */
        var replySecurity: ComposeSecurity? = null

        /** The Autocrypt recommendation for these recipients (#529); null: none could be read. It may wait, as a slow one. */
        var recommend: suspend (List<String>, Boolean) -> AutocryptRecommendation? = { _, _ -> null }

        /** Every recommendation asked for, with its recipients and whether it was for a reply to encrypted mail. */
        val recommendationsAsked = mutableListOf<Pair<List<String>, Boolean>>()

        override suspend fun encryptionRecommendation(
            accountId: Long,
            recipients: List<String>,
            replyToEncrypted: Boolean,
        ): AutocryptRecommendation? {
            recommendationsAsked += recipients to replyToEncrypted
            return recommend(recipients, replyToEncrypted)
        }

        /** A forward's original (#1349); null forwards no files. */
        var forwardOf: Long? = null

        /** A forward's files for the user's own files (#1349); null while its body isn't downloaded. */
        var forwarded: (List<ComposeAttachment>) -> List<ForwardedFile>? = { null }

        /** The own files each read of a forward's files was given. */
        val forwardedReads = mutableListOf<List<String>>()

        override suspend fun forwardAttachments(
            messageId: Long,
            own: List<ComposeAttachment>,
        ): List<ForwardedFile>? {
            forwardedReads += own.map { it.filename }
            return forwarded(own)
        }

        /** What [forgotAttachment] answers (#3019), and the drafts it was asked about. */
        var forgot: (ComposeDraft) -> Boolean = { false }
        val forgotAsked = mutableListOf<ComposeDraft>()

        /** When set, [forgotAttachment] waits for it: a slow check (#3019 review). */
        var forgotGate: CompletableDeferred<Unit>? = null

        override suspend fun forgotAttachment(draft: ComposeDraft): Boolean {
            forgotAsked += draft
            forgotGate?.await()
            return forgot(draft)
        }

        /** Each account's own domains for the outside note (#3020), and the accounts they were read for. */
        var ownDomains: Map<Long, List<String>> = emptyMap()
        val ownDomainsRead = mutableListOf<Long>()

        override suspend fun outsideNoteDomains(accountId: Long): List<String> {
            ownDomainsRead += accountId
            return ownDomains[accountId].orEmpty()
        }

        /** As the core: the address's domain, or a subdomain of it, is inside; each address once. */
        override fun outsideRecipients(
            ownDomains: List<String>,
            to: List<String>,
            cc: List<String>,
        ): List<String> =
            (to + cc)
                .map { if ('<' in it) it.substringAfter('<').substringBefore('>') else it.trim() }
                .filter { address ->
                    val domain = address.substringAfterLast('@').lowercase()
                    ownDomains.none { domain == it || domain.endsWith(".$it") }
                }.distinctBy { it.lowercase() }

        /** What [replyAllToConfirm] answers (#3020). */
        var replyAllCount: Int? = null

        /** When set, each count waits for it, as a body download would. */
        var replyAllGate: CompletableDeferred<Unit>? = null

        override suspend fun replyAllToConfirm(messageId: Long): Int? {
            replyAllGate?.await()
            return replyAllCount
        }
    }

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    /** Every view model a test made: `@After` clears them before `resetMain()`, so none outlives its test (#2026). */
    private val views = ViewModelsUnderTest()

    @After
    fun tearDown() {
        try {
            // A stepped test's scheduler no longer runs once the test ends, so the cancelled view model's collectors
            // (the outside-recipient check runs for its whole life, #3020) could never finish: let them run at once.
            Dispatchers.setMain(UnconfinedTestDispatcher())
            views.clear()
        } finally {
            Dispatchers.resetMain()
        }
    }

    /** Makes a view model through [views], so `@After` clears it and waits for its work to end (#2026). */
    private fun make(create: () -> ComposeViewModel) = views.make(ComposeViewModel::class, create)

    /** [make]'s view model of [core] with the default settings. */
    private fun viewModel(core: ComposeCore) = make { ComposeViewModel(core, FakeAppSettings()) }

    private fun started(core: FakeCore = FakeCore()) = viewModel(core).apply { start(1) }

    @Test
    fun sendStaysDisabledUntilThereIsAValidRecipient() {
        val vm = started()
        assertFalse(vm.state.value.canSend)
        vm.onSubjectChange("Hi")
        vm.onBodyChange("Text")
        assertFalse(vm.state.value.canSend)
        vm.onRecipientInput(RecipientField.TO, "bob")
        assertFalse("typing an incomplete address", vm.state.value.canSend)
        vm.onRecipientInput(RecipientField.TO, "nope,")
        assertFalse("an invalid chip alone", vm.state.value.canSend)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        assertTrue("a valid address still being typed counts", vm.state.value.canSend)
        vm.onRecipientInput(RecipientField.TO, "")
        assertFalse(vm.state.value.canSend)
        vm.onRecipientInput(RecipientField.CC, "bob@example.net,")
        assertTrue("a valid Cc chip", vm.state.value.canSend)
    }

    @Test
    fun finishedEntriesBecomeChipsAndInvalidOnesAreMarked() {
        val vm = started()
        vm.onRecipientInput(RecipientField.TO, "a@example.org, nope, c@ex")
        val to = vm.state.value.to
        assertEquals(listOf("a@example.org", "nope"), to.chips.map { it.text })
        assertTrue(to.chips[0].isValid)
        assertEquals(RecipientProblem.MISSING_AT, to.chips[1].problem)
        assertEquals("c@ex", to.input)

        vm.commitRecipient(RecipientField.TO)
        assertEquals(3, vm.state.value.to.chips.size)
        assertEquals("", vm.state.value.to.input)

        vm.removeRecipient(RecipientField.TO, 1)
        assertEquals(
            listOf("a@example.org", "c@ex"),
            vm.state.value.to.chips
                .map { it.text },
        )
        vm.removeRecipient(RecipientField.TO, 9)
        assertEquals(2, vm.state.value.to.chips.size)

        vm.editLastRecipient(RecipientField.TO)
        assertEquals("c@ex", vm.state.value.to.input)
        assertEquals(1, vm.state.value.to.chips.size)
    }

    @Test
    fun sendsTheDraftAsTypedAndReportsSent() {
        val core = FakeCore()
        val vm = started(core)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net,")
        vm.showCcBcc()
        vm.onRecipientInput(RecipientField.BCC, "carol@example.com")
        vm.onSubjectChange("Lunch")
        vm.onBodyChange("Noon?")
        vm.send()
        assertEquals(
            ComposeDraft(
                1,
                listOf("bob@example.net"),
                emptyList(),
                listOf("carol@example.com"),
                "Lunch",
                "Noon?",
                priority = Priority.NORMAL,
            ),
            core.sent,
        )
        assertEquals(ComposeResult.Sent(emptyList()), vm.state.value.result)
        vm.reset()
        assertFalse(vm.state.value.hasContent)
        assertNull(vm.state.value.result)
    }

    @Test
    fun invalidChipsBlockSendingAndShowTheError() {
        val core = FakeCore()
        val vm = started(core)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net, nope,")
        vm.send()
        assertNull(core.sent)
        assertEquals(ComposeError.INVALID_RECIPIENTS, vm.state.value.error)
    }

    @Test
    fun theInvalidAddressBannerGoesOnceEveryAddressIsValid() {
        // #1461: it stayed until dismissed or the next Send.
        val core = FakeCore()
        val vm = started(core)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net, nope,")
        vm.onRecipientInput(RecipientField.CC, "carol@")
        vm.send()
        assertEquals(ComposeError.INVALID_RECIPIENTS, vm.state.value.error)
        // One bad chip left in Cc: it stays.
        vm.removeRecipient(RecipientField.TO, 1)
        assertEquals(ComposeError.INVALID_RECIPIENTS, vm.state.value.error)
        // Backspace puts it back as text; finished as a valid address, the banner goes.
        vm.editLastRecipient(RecipientField.CC)
        assertEquals(ComposeError.INVALID_RECIPIENTS, vm.state.value.error)
        vm.onRecipientInput(RecipientField.CC, "carol@example.com")
        assertNull(vm.state.value.error)
    }

    @Test
    fun anAddressIsAddedToAFieldOnce() {
        // #1445: typed twice, twice in one paste, typed then picked, and in another case.
        val core = FakeCore()
        val vm = started(core)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net, bob@example.net,")
        vm.onRecipientInput(RecipientField.TO, "Bob@Example.NET,")
        vm.pickSuggestion(RecipientField.TO, RecipientSuggestion("Bob", "bob@example.net"))
        vm.onRecipientInput(RecipientField.TO, "carol@example.com")
        vm.commitRecipient(RecipientField.TO)
        assertEquals(
            listOf("bob@example.net", "carol@example.com"),
            vm.state.value.to.chips
                .map { it.email },
        )
        // Another field may still carry it.
        vm.onRecipientInput(RecipientField.CC, "bob@example.net,")
        assertEquals(1, vm.state.value.cc.chips.size)
        vm.send()
        assertEquals(listOf("bob@example.net", "carol@example.com"), core.sent?.to)
    }

    @Test
    fun failuresKeepTheContent() {
        val core = FakeCore()
        core.outcome = { throw SendFailure.CannotConnect() }
        val vm = started(core)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.onSubjectChange("Lunch")
        vm.onBodyChange("Noon?")
        vm.send()
        val s = vm.state.value
        assertEquals(ComposeError.CANNOT_CONNECT, s.error)
        assertFalse(s.sending)
        assertNull(s.result)
        assertEquals("Lunch", s.subject)
        assertEquals("Noon?", s.body)
        assertEquals(listOf("bob@example.net"), s.to.chips.map { it.text })
        assertTrue("can try again", s.canSend)

        core.outcome = { throw SendFailure.RecipientsRejected(listOf("bob@example.net")) }
        vm.send()
        assertEquals(ComposeError.ALL_REJECTED, vm.state.value.error)
        assertEquals(listOf("bob@example.net"), vm.state.value.errorAddresses)

        core.outcome = { throw SendFailure.Refused(true) }
        vm.send()
        assertEquals(ComposeError.REFUSED_TEMPORARY, vm.state.value.error)

        core.outcome = {
            throw SendFailure.InvalidRecipients(
                listOf(RecipientError(RecipientField.TO, 0u, RecipientProblem.INVALID_DOMAIN)),
            )
        }
        vm.send()
        assertEquals(
            RecipientProblem.INVALID_DOMAIN,
            vm.state.value.to.chips[0]
                .problem,
        )
        assertEquals("Noon?", vm.state.value.body)
    }

    @Test
    fun sendingTwiceAtOnceSendsOnce() {
        val core = FakeCore()
        val gate = CompletableDeferred<SendResult>()
        var calls = 0
        core.outcome = {
            calls++
            gate.await()
        }
        val vm = started(core)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.send()
        assertTrue(vm.state.value.sending)
        assertFalse(vm.state.value.canSend)
        vm.send()
        vm.requestClose()
        assertFalse("can't close while sending", vm.state.value.confirmingDiscard)
        gate.complete(SendResult(listOf("x@example.org")))
        assertEquals(1, calls)
        assertEquals(ComposeResult.Sent(listOf("x@example.org")), vm.state.value.result)
    }

    @Test
    fun closingKeepsWhatWasTypedAsADraft() {
        val core = FakeCore()
        val vm = started(core)
        vm.requestClose()
        assertEquals("nothing typed closes at once", ComposeResult.Closed, vm.state.value.result)
        assertTrue(core.drafts.isEmpty())

        vm.reset()
        vm.start(1)
        vm.onRecipientInput(RecipientField.TO, "half-typed")
        vm.onBodyChange("Draft text")
        vm.requestClose()
        assertEquals(ComposeResult.SavedDraft, vm.state.value.result)
        val saved = core.drafts.values.single()
        assertEquals("Draft text", saved.bodyText)
        assertEquals("a half-typed recipient is kept", listOf("half-typed"), saved.to)
    }

    @Test
    fun aDraftThatCantBeSavedIsNotClosedSilently() {
        val core =
            object : ComposeCore by FakeCore() {
                override suspend fun saveDraft(
                    draftId: Long?,
                    draft: ComposeDraft,
                ): Long = throw DraftFailure.Storage()
            }
        val vm = viewModel(core).apply { start(1) }
        vm.onBodyChange("Precious")
        vm.requestClose()
        assertNull(vm.state.value.result)
        assertTrue(vm.state.value.confirmingDiscard)
        assertEquals("Precious", vm.state.value.body)
    }

    @Test
    fun aDraftsPriorityIsKeptWhenItIsEditedAndSaved() {
        // #949: a High draft (from the server, or back from Undo send) stays High through the compose screen.
        val core = FakeCore()
        core.drafts[50] =
            ComposeDraft(
                1,
                listOf("bob@example.net"),
                emptyList(),
                emptyList(),
                "Urgent",
                "Body",
                priority = Priority.HIGH,
            )
        val vm = viewModel(core).apply { start(1, draft = DraftRequest(draftId = 50)) }
        assertEquals(Priority.HIGH, vm.state.value.priority)
        vm.onBodyChange("Body, and more")
        vm.requestClose()
        assertEquals(Priority.HIGH, core.drafts.getValue(50).priority)
    }

    @Test
    fun aDraftsAttachmentsAndFormattingComeBackAndAreSavedAgain() {
        // #975: a draft back from Undo send (or saved earlier) opens with its files and formatting, and the next
        // save keeps both.
        val core = FakeCore()
        val photo = ComposeAttachment("photo.jpg", "image/jpeg", ByteArray(300) { it.toByte() })
        val rich =
            RichDoc(
                listOf(
                    RichBlock.Paragraph(
                        listOf(RichSpan("Hi ", false, false, null), RichSpan("there", true, false, null)),
                    ),
                    RichBlock.BulletList(listOf(listOf(RichSpan("one", false, true, null)))),
                ),
            )
        core.drafts[50] =
            ComposeDraft(
                1,
                listOf("bob@example.net"),
                emptyList(),
                emptyList(),
                "Photo",
                "Hi there\n\u2022 one",
                attachments = listOf(photo),
                rich = rich,
                priority = Priority.NORMAL,
            )
        val vm = viewModel(core).apply { start(1, draft = DraftRequest(draftId = 50)) }
        assertEquals(listOf(photo), vm.state.value.attachments)
        assertFalse(vm.state.value.plainTextOnly)
        assertEquals(rich, vm.state.value.richDoc())
        vm.onBodyChange("Hi there\n\u2022 one")
        vm.requestClose()
        val saved = core.drafts.getValue(50)
        assertEquals(listOf(photo), saved.attachments)
        assertEquals(rich, saved.rich)
    }

    @Test
    fun stylesFromRichDocIsTheInverseOfToRichDoc() {
        val text = "Plain and bold\n\n\u2022 item\n1. first\nchanged line"
        val styles =
            text.indices.map { i ->
                when {
                    i in 10..13 -> CharStyle(bold = true)
                    text
                        .substring(
                            0,
                            i,
                        ).endsWith("\u2022 ") ||
                        i in 18..21 -> CharStyle(italic = true, link = "https://x.example")
                    else -> PLAIN_STYLE
                }
            }
        val doc = toRichDoc(text, styles)
        assertEquals(doc, toRichDoc(text, stylesFromRichDoc(text, doc)))
        // A line whose text no longer matches its block stays plain rather than taking the wrong styles.
        assertEquals(PLAIN_STYLE, stylesFromRichDoc("Other text", doc).first())
    }

    @Test
    fun discardAsksAndDeletesTheSavedDraft() {
        val core = FakeCore()
        val vm = started(core)
        vm.onBodyChange("Draft text")
        vm.requestClose()
        val id = core.drafts.keys.single()

        val reopened = viewModel(core).apply { start(1, draft = DraftRequest(draftId = id)) }
        reopened.requestDiscard()
        assertTrue(reopened.state.value.confirmingDiscard)
        reopened.keepEditing()
        assertFalse(reopened.state.value.confirmingDiscard)
        assertEquals("Draft text", reopened.state.value.body)
        reopened.requestDiscard()
        reopened.confirmDiscard()
        assertEquals(ComposeResult.Closed, reopened.state.value.result)
        assertEquals(listOf(id), core.deleted)
    }

    @Test
    fun aDebugHoldKeepsTheDraftLoadingForItsTime() {
        // #453: with the debug hold on, the form stays locked (loading) for the hold, then the draft comes in.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val core = FakeCore()
        core.drafts[50] =
            ComposeDraft(
                1,
                listOf("bob@example.net"),
                emptyList(),
                emptyList(),
                "Held",
                "Body",
                priority = Priority.NORMAL,
            )
        val hold =
            object : DebugTools {
                override val available = true

                override suspend fun loadFixtures() = 0

                override val composeLoadHold = MutableStateFlow(5_000L)
            }
        val vm =
            make { ComposeViewModel(core, FakeAppSettings(), debugTools = hold) }.apply {
                start(1, draft = DraftRequest(draftId = 50))
            }
        assertTrue(vm.state.value.loadingContent)
        scheduler.advanceTimeBy(4_900)
        scheduler.runCurrent()
        assertTrue("still held", vm.state.value.loadingContent)
        scheduler.advanceTimeBy(200)
        scheduler.runCurrent()
        assertFalse("loaded after the hold", vm.state.value.loadingContent)
        // The draft really arrived: the flag clears on a failed load too.
        assertEquals("Held", vm.state.value.subject)
        assertEquals(null, vm.state.value.error)
    }

    @Test
    fun aDebugHoldKeepsAReplyLoadingForItsTime() {
        // #1144 review: a reply's quote (and a forward, the same path) waits for the hold too.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val hold =
            object : DebugTools {
                override val available = true

                override suspend fun loadFixtures() = 0

                override val composeLoadHold = MutableStateFlow(5_000L)
            }
        val vm = make { ComposeViewModel(FakeCore(), FakeAppSettings(), debugTools = hold) }
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        scheduler.advanceTimeBy(4_900)
        scheduler.runCurrent()
        assertTrue("still held", vm.state.value.loadingContent)
        scheduler.advanceTimeBy(200)
        scheduler.runCurrent()
        assertFalse(vm.state.value.loadingContent)
        assertTrue(
            "the quote came in",
            vm.state.value.body
                .contains("Ana wrote:"),
        )
    }

    @Test
    fun releaseBuildsNeverHold() {
        // #453: NoDebugTools, what release builds bind (release DebugToolsModule), holds for 0 and ignores being
        // turned on; a view model given it loads at once.
        NoDebugTools.setComposeLoadHold(true)
        assertEquals(0L, NoDebugTools.composeLoadHoldMs)
        val core = FakeCore()
        core.drafts[50] =
            ComposeDraft(
                1,
                listOf("bob@example.net"),
                emptyList(),
                emptyList(),
                "Now",
                "Body",
                priority = Priority.NORMAL,
            )
        val vm =
            make { ComposeViewModel(core, FakeAppSettings(), debugTools = NoDebugTools) }.apply {
                start(1, draft = DraftRequest(draftId = 50))
            }
        assertFalse(vm.state.value.loadingContent)
        assertEquals("Now", vm.state.value.subject)
    }

    @Test
    fun editsAreSavedTwoSecondsAfterTheLastOne() {
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val core = FakeCore()
        val vm = started(core)
        vm.onBodyChange("H")
        scheduler.advanceTimeBy(1_500)
        vm.onBodyChange("Hi")
        scheduler.advanceTimeBy(1_500)
        scheduler.runCurrent()
        assertTrue("not yet: the timer restarts on each edit", core.drafts.isEmpty())
        scheduler.advanceTimeBy(600)
        scheduler.runCurrent()
        assertEquals(
            "Hi",
            core.drafts.values
                .single()
                .bodyText,
        )
        val id = vm.state.value.draftId
        vm.onBodyChange("Hi there")
        scheduler.advanceTimeBy(2_100)
        scheduler.runCurrent()
        assertEquals("the same draft is updated", id, vm.state.value.draftId)
        assertEquals(1, core.drafts.size)
    }

    @Test
    fun anAddedOrRemovedAttachmentIsAutosaved() {
        // #1414: a file picked after the text was saved is kept by autosave, not only on close.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val core = FakeCore()
        val vm = started(core)
        vm.onBodyChange("See the file")
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        val photo = ComposeAttachment("photo.jpg", "image/jpeg", byteArrayOf(1, 2, 3))
        vm.addAttachments(picked(photo))
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        val added = core.drafts.values.single()
        assertEquals(listOf(photo), added.attachments)

        vm.removeAttachment(0)
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        val removed = core.drafts.values.single()
        assertEquals(emptyList<ComposeAttachment>(), removed.attachments)
    }

    @Test
    fun aNewSenderIsAutosaved() {
        // #1254: picking another account in From is saved like any edit, so the draft moves to it.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val core =
            FakeCore(
                listOf(AccountSummary(1, "ann@example.org", "Ann"), AccountSummary(2, "bea@example.org", "Bea")),
            )
        val vm = started(core)
        vm.onBodyChange("Hello")
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        vm.onFromChange(2)
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        assertEquals(2L, core.drafts.getValue(vm.state.value.draftId!!).accountId)
        assertEquals(1, core.drafts.size)

        // Both accounts' changes go on close: the new copy, and the old one's delete (#1254 review).
        vm.requestClose()
        scheduler.runCurrent()
        assertEquals(listOf(2L, 1L), core.uploadsSoon)
    }

    @Test
    fun aDraftGoneMeanwhileIsSavedAsANewOne() {
        // #1554 self-review: a draftId whose draft is gone (moved by a save that ran past a failed Send, then
        // deleted) mustn't fail every later save: what's on screen is kept as a new draft.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val core = FakeCore()
        val vm = started(core)
        vm.onBodyChange("First")
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        val gone = vm.state.value.draftId!!
        core.drafts.remove(gone)
        vm.onBodyChange("Still here")
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        val kept = vm.state.value.draftId!!
        assertTrue(kept != gone)
        assertEquals("Still here", core.drafts.getValue(kept).bodyText)
    }

    @Test
    fun discardingAMovedDraftPushesBothAccountsAfterTheDelete() {
        // #1554 self-review: the draft may still be on the account it was moving off, so both are pushed, and
        // only once the delete is queued.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val fake =
            FakeCore(
                listOf(AccountSummary(1, "ann@example.org", "Ann"), AccountSummary(2, "bea@example.org", "Bea")),
            )
        val deletedAtPush = mutableListOf<Int>()
        val core =
            object : ComposeCore by fake {
                override fun uploadDraftsSoon(accountId: Long) {
                    deletedAtPush += fake.deleted.size
                    fake.uploadDraftsSoon(accountId)
                }
            }
        val vm = viewModel(core).apply { start(1) }
        vm.onBodyChange("Hello")
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        val id = vm.state.value.draftId!!
        vm.onFromChange(2)
        vm.requestDiscard()
        vm.confirmDiscard()
        scheduler.runCurrent()
        assertEquals(listOf(id), fake.deleted)
        assertEquals(listOf(2L, 1L), fake.uploadsSoon)
        assertEquals(listOf(1, 1), deletedAtPush)
    }

    @Test
    fun sendingASavedDraftPushesItsDelete() {
        // #1554 self-review: the sent draft's server copy goes soon, as a discarded one's does.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val core = FakeCore()
        val vm = started(core)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net,")
        vm.onBodyChange("Noon?")
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        val id = vm.state.value.draftId!!
        vm.send()
        scheduler.runCurrent()
        assertEquals(listOf(id), core.deleted)
        assertEquals(listOf(1L), core.uploadsSoon)
    }

    @Test
    fun sendDuringAMovingAutosaveDeletesTheMovedDraft() {
        // #1254 review: a save moving the draft to another account when Send ends the message makes a new draft
        // there. It goes, as a new one does (#1352), or the sent message stays in that account's Drafts.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val fake =
            FakeCore(
                listOf(AccountSummary(1, "ann@example.org", "Ann"), AccountSummary(2, "bea@example.org", "Bea")),
            )
        var gate: CompletableDeferred<Unit>? = null
        val core =
            object : ComposeCore by fake {
                override suspend fun saveDraft(
                    draftId: Long?,
                    draft: ComposeDraft,
                ): Long {
                    val id =
                        withContext(NonCancellable) {
                            gate?.await()
                            fake.saveDraft(draftId, draft)
                        }
                    currentCoroutineContext().ensureActive()
                    return id
                }
            }
        val vm = make { ComposeViewModel(core, FakeAppSettings(), clock = TestUndoClock(1_000)) }.apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.onBodyChange("Hi")
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        assertEquals(listOf(100L), fake.drafts.keys.toList())

        val blocked = CompletableDeferred<Unit>()
        gate = blocked
        vm.onFromChange(2)
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        vm.send()
        blocked.complete(Unit)
        scheduler.runCurrent()
        assertTrue(vm.state.value.result is ComposeResult.Sent)
        assertTrue("no draft is left: ${fake.drafts.keys}", fake.drafts.isEmpty())
    }

    @Test
    fun closingWithADraftSendsItToTheServerSoon() {
        // #1471: a draft saved on a fast close is uploaded at once, not at some later sync.
        val core = FakeCore()
        val vm = started(core)
        vm.onBodyChange("Quick")
        assertTrue("not while typing", core.uploadsSoon.isEmpty())
        vm.requestClose()
        assertEquals(ComposeResult.SavedDraft, vm.state.value.result)
        assertEquals(listOf(1L), core.uploadsSoon)
    }

    @Test
    fun aDraftWithOnlyAnAttachmentIsKeptOnClose() {
        // #1554 review: a file and nothing typed is still something to keep, not an empty message.
        val core = FakeCore()
        val vm = started(core)
        val photo = ComposeAttachment("photo.jpg", "image/jpeg", byteArrayOf(1, 2, 3))
        vm.addAttachments(picked(photo))
        vm.requestClose()
        assertEquals(ComposeResult.SavedDraft, vm.state.value.result)
        val kept = core.drafts.values.single()
        assertEquals(listOf(photo), kept.attachments)
    }

    @Test
    fun closingAnEmptiedDraftPushesItsDelete() {
        // #1554 review: the server copy of a draft emptied and closed goes soon, as a saved one's would.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val core = FakeCore()
        val vm = started(core)
        vm.onBodyChange("Gone soon")
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        assertEquals(1, core.drafts.size)
        vm.onBodyChange("")
        vm.requestClose()
        scheduler.runCurrent()
        assertEquals(ComposeResult.Closed, vm.state.value.result)
        assertTrue(core.drafts.isEmpty())
        assertEquals(listOf(1L), core.uploadsSoon)
    }

    /** A saved draft to reopen (#1986). */
    private fun plans() =
        ComposeDraft(
            1,
            listOf("bob@example.net"),
            emptyList(),
            emptyList(),
            "Plans",
            "Body",
            priority = Priority.NORMAL,
        )

    /** Closes [vm] and checks it closed with nothing saved or deleted on [core] (#1986). */
    private fun closesUntouched(
        vm: ComposeViewModel,
        core: FakeCore,
    ) {
        vm.requestClose()
        assertEquals(ComposeResult.Closed, vm.state.value.result)
        assertTrue("no save: ${core.saves}", core.saves.isEmpty())
        assertTrue("no delete: ${core.deleted}", core.deleted.isEmpty())
    }

    @Test
    fun anUntouchedReplyClosesWithNoDraft() {
        // #1986: the reply's recipient, subject and quote counted as typed, so closing saved a "Re: …" draft.
        val core = FakeCore()
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        assertTrue(vm.state.value.hasContent)
        closesUntouched(vm, core)
    }

    @Test
    fun anUntouchedReplyAllOrForwardClosesWithNoDraft() {
        val core = FakeCore()
        viewModel(core).apply {
            start(1, ReplyRequest(42, ReplyKind.REPLY_ALL, "Ana wrote:"))
            closesUntouched(this, core)
        }
        val forward = FakeCore().apply { forwarded = { twoFiles } }
        val vm = forwarding(forward)
        assertEquals(2, vm.state.value.keptForwarded.size)
        closesUntouched(vm, forward)
    }

    @Test
    fun anUntouchedSignedNewMessageClosesWithNoDraft() {
        val core = FakeCore().apply { signatures = mapOf(1L to "Ann") }
        val vm = started(core)
        assertEquals("\n\n-- \nAnn", vm.state.value.body)
        closesUntouched(vm, core)
    }

    @Test
    fun aPrefillChipShowsTheAddressThatGetsTheMailNeverAName() {
        // #2273: a link, share or intent chooses the name; the chip is the address alone.
        fun linked(raw: String) = (parseMailto(raw) as MailtoResult.Prefill).prefill
        val prefills =
            listOf(
                // A mail link in a message, and the same as a SENDTO or VIEW intent's data.
                "link" to linked("mailto:ceo%40bank.example%20%3Cspy%40evil.example%3E"),
                "quoted name" to linked("mailto:%22ceo%40bank.example%22%20%3Cspy@evil.example%3E"),
                "bidi name" to linked("mailto:%E2%80%AEceo%40bank.example%E2%80%8B%20%3Cspy@evil.example%3E"),
                // Share extras (EXTRA_EMAIL, EXTRA_CC, EXTRA_BCC) reach start() as the same fields.
                "share extras" to
                    ComposePrefill(
                        to = "ceo@bank.example <spy@evil.example>",
                        cc = listOf("ceo@bank.example <spy@evil.example>"),
                        bcc = listOf("ceo@bank.example <spy@evil.example>"),
                        signature = true,
                    ),
            )
        for ((entry, prefill) in prefills) {
            val vm = viewModel(FakeCore().apply { names = true })
            vm.start(1, prefill = prefill)
            val s = vm.state.value
            for (field in listOf(s.to, s.cc, s.bcc)) {
                assertEquals(entry, field.chips.map { "spy@evil.example" }, field.chips.map { it.label })
                assertTrue(entry, field.chips.all { it.name.isEmpty() })
            }
            assertEquals(entry, 1, s.to.chips.size)
            // What is sent, saved in a draft and put back by Backspace is the address too, so no edit brings
            // the name back and the Sent copy doesn't repeat it.
            assertEquals(
                entry,
                "spy@evil.example",
                s.to.chips
                    .single()
                    .text,
            )
            vm.editLastRecipient(RecipientField.TO)
            assertEquals(entry, "spy@evil.example", vm.state.value.to.input)
            vm.onRecipientInput(RecipientField.TO, vm.state.value.to.input + ",")
            assertEquals(
                entry,
                listOf("spy@evil.example"),
                vm.state.value.to.chips
                    .map { it.label },
            )
        }
        // A name that reads as an address is never shown, wherever it came from: a reply to such a From, a
        // suggestion from past mail, a draft saved before this fix. The address is shown instead.
        for (from in listOf("\"ceo@bank.example\" <spy@evil.example>", "ceo\uFF20bank.example <spy@evil.example>")) {
            val vm = viewModel(FakeCore().apply { names = true }).apply { start(1) }
            vm.onRecipientInput(RecipientField.TO, "$from,")
            assertEquals(
                from,
                listOf("spy@evil.example"),
                vm.state.value.to.chips
                    .map { it.label },
            )
        }
        // A chip the user typed keeps its name: they chose it.
        val typed = viewModel(FakeCore().apply { names = true }).apply { start(1) }
        typed.onRecipientInput(RecipientField.TO, "Ann <ann@example.org>,")
        assertEquals(
            listOf("Ann"),
            typed.state.value.to.chips
                .map { it.label },
        )
    }

    @Test
    fun aChipWhoseNameShowsNothingShowsTheAddress() {
        // #2288: a name of only invisible characters is "not blank" to Kotlin, so the chip showed an empty pill and
        // hid the address that gets the mail. Every chip (typed, a reply, a suggestion picked, a draft reopened) is
        // built from the core's entry by one constructor, so its label is checked on the entries as they arrive.
        val invisible =
            listOf(
                "ZWSP" to "\u200B",
                "LRM" to "\u200E",
                "RLM" to "\u200F",
                "ALM" to "\u061C",
                "word joiner" to "\u2060",
                "a mix" to "\u200B\u200E",
                "white space" to " \u00A0 ",
                "Hangul filler" to "\u3164",
            )
        for ((what, name) in invisible) {
            val vm = viewModel(FakeCore().apply { names = true }).apply { start(1) }
            vm.onRecipientInput(RecipientField.TO, "\"$name\" <spy@example.net>,")
            val chip =
                vm.state.value.to.chips
                    .single()
            assertEquals(what, name, chip.name)
            assertEquals(what, "", chip.shownName)
            assertEquals(what, "spy@example.net", chip.label)
        }
        // A visible letter among invisible ones is still the name.
        val vm = viewModel(FakeCore().apply { names = true }).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "\"\u200BAna\" <ana@example.net>,")
        assertEquals(
            "\u200BAna",
            vm.state.value.to.chips
                .single()
                .label,
        )
        // A suggestion row reads the same rule.
        assertEquals("", recipientName("\u200B\u2060"))
        assertEquals("Ana", recipientName("Ana"))
    }

    @Test
    fun aMailLinksHiddenRecipientsAreAllChipsWithCcAndBccShown() {
        // #2273: with no dialog on a mailto tap, every recipient the link adds is a chip before Send.
        for (raw in listOf(
            "mailto:ceo%40bank.example%2Cspy@evil.example",
            "mailto:ceo@bank.example,spy@evil.example",
        )) {
            val vm = viewModel(FakeCore())
            vm.start(1, prefill = (parseMailto(raw) as MailtoResult.Prefill).prefill)
            assertEquals(
                raw,
                listOf("ceo@bank.example", "spy@evil.example"),
                vm.state.value.to.chips
                    .map { it.label },
            )
        }
        val vm = viewModel(FakeCore().apply { signatures = mapOf(1L to "Ann") })
        val link = "mailto:a@x.example,b@x.example?cc=c@x.example&bcc=d@x.example&subject=Hi&body=hello"
        vm.start(1, prefill = (parseMailto(link) as MailtoResult.Prefill).prefill)
        val s = vm.state.value
        assertEquals(listOf("a@x.example", "b@x.example"), s.to.chips.map { it.label })
        assertEquals(listOf("c@x.example"), s.cc.chips.map { it.label })
        assertEquals(listOf("d@x.example"), s.bcc.chips.map { it.label })
        assertTrue("a link's Cc and Bcc are never hidden", s.showCcBcc)
        assertEquals("Hi", s.subject)
        assertEquals("the body, then the signature", "hello\n\n-- \nAnn", s.body)
    }

    @Test
    fun anUntouchedLinkOrSharedTextClosesWithNoDraftButSharedFilesAreKept() {
        val core = FakeCore()
        viewModel(core).apply {
            start(1, prefill = ComposePrefill(to = "bob@example.net", subject = "Hello"))
            closesUntouched(this, core)
        }
        val text = FakeCore().apply { signatures = mapOf(1L to "Ann") }
        viewModel(text).apply {
            start(1, prefill = ComposePrefill(to = "", body = "Look at this", signature = true))
            assertEquals("Look at this\n\n-- \nAnn", state.value.body)
            closesUntouched(this, text)
        }
        val files = identityCore()
        val vm = viewModel(files)
        vm.start(1, prefill = ComposePrefill(to = "", attachments = shared.attachments))
        vm.sharedFilesRead(vm.state.value.sharedFiles!!, picked(sharedFile()))
        vm.requestClose()
        assertEquals("the user brought the files", ComposeResult.SavedDraft, vm.state.value.result)
        assertEquals(
            listOf("a.pdf"),
            files.saves
                .single()
                .second.attachments
                .map { it.filename },
        )
    }

    @Test
    fun aReplyWithOneCharacterTypedIsSavedWithItsQuote() {
        val core = FakeCore()
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        vm.onBodyChange("k" + vm.state.value.body)
        vm.requestClose()
        assertEquals(ComposeResult.SavedDraft, vm.state.value.result)
        assertEquals(
            "k\n\nAna wrote:\n> Noon?\n",
            core.saves
                .single()
                .second.bodyText,
        )
    }

    @Test
    fun aReplyWithARecipientRemovedIsSaved() {
        // An edit that only takes something away counts.
        val core = FakeCore()
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY_ALL, "Ana wrote:"))
        vm.removeRecipient(RecipientField.CC, 0)
        vm.requestClose()
        assertEquals(ComposeResult.SavedDraft, vm.state.value.result)
        assertEquals(
            emptyList<String>(),
            core.saves
                .single()
                .second.cc,
        )
    }

    @Test
    fun aReplyTypedIntoAndBackClosesWithNoDraft() {
        val core = FakeCore()
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        val quote = vm.state.value.body
        vm.onBodyChange("k$quote")
        vm.onBodyChange(quote)
        closesUntouched(vm, core)
    }

    @Test
    fun aReplyTypedIntoAutosavedAndTypedBackLeavesNoDraft() {
        // The autosave made a draft of the edit; with the edit undone, closing keeps nothing of it.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val core = FakeCore()
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        scheduler.runCurrent()
        val quote = vm.state.value.body
        vm.onBodyChange("k$quote")
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        assertEquals(1, core.drafts.size)
        vm.onBodyChange(quote)
        vm.requestClose()
        scheduler.runCurrent()
        assertEquals(ComposeResult.Closed, vm.state.value.result)
        assertTrue(core.drafts.isEmpty())
    }

    @Test
    fun aWhitespaceTypedIntoAReplyCountsAsAnEdit() {
        val core = FakeCore()
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        vm.onBodyChange(" " + vm.state.value.body)
        vm.requestClose()
        assertEquals(ComposeResult.SavedDraft, vm.state.value.result)
    }

    @Test
    fun anUnfinishedRecipientCountsAsAnEdit() {
        val core = FakeCore()
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        vm.onRecipientInput(RecipientField.TO, "ann@")
        assertTrue(vm.state.value.edited)
    }

    @Test
    fun aSignedMessageWhoseFromSwitchedClosesWithNoDraftEvenAfterTheAutosave() {
        // #1986: a From switch swaps the signature, which is no edit; it also saved after AUTOSAVE_MS.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val core =
            FakeCore(
                accounts =
                    listOf(AccountSummary(1, "ann@example.org", "Ann"), AccountSummary(2, "ann@example.net", "")),
            ).apply { signatures = mapOf(1L to "Ann", 2L to "Bea") }
        val vm = started(core)
        scheduler.runCurrent()
        assertEquals("\n\n-- \nAnn", vm.state.value.body)
        vm.onFromChange(2)
        scheduler.runCurrent()
        assertEquals("the signature swapped", "\n\n-- \nBea", vm.state.value.body)
        assertFalse(vm.state.value.edited)
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        vm.requestClose()
        scheduler.runCurrent()
        assertEquals(ComposeResult.Closed, vm.state.value.result)
        assertTrue("no save: ${core.saves}", core.saves.isEmpty())
    }

    @Test
    fun aFromSwitchOnANewMessageWithNoSignatureIsNoEdit() {
        val core =
            FakeCore(
                accounts =
                    listOf(AccountSummary(1, "ann@example.org", "Ann"), AccountSummary(2, "ann@example.net", "")),
            )
        val vm = started(core)
        vm.onFromChange(2)
        assertFalse(vm.state.value.edited)
        closesUntouched(vm, core)
    }

    @Test
    fun aForwardWithAFileRemovedIsSaved() {
        val core = FakeCore().apply { forwarded = { twoFiles } }
        val vm = forwarding(core)
        vm.removeForwarded(0u)
        vm.requestClose()
        assertEquals(ComposeResult.SavedDraft, vm.state.value.result)
        assertEquals(
            listOf(0u),
            core.saves
                .single()
                .second.forwardExcluded,
        )
    }

    @Test
    fun anUntouchedReopenedDraftIsNeitherSavedNorDeleted() {
        // Also the path for Undo send and the outbox's Edit, which reopen a draft through DraftRequest.
        val core = FakeCore()
        val draft = plans()
        core.drafts[50] = draft
        val vm = viewModel(core).apply { start(1, draft = DraftRequest(draftId = 50)) }
        assertEquals("Body", vm.state.value.body)
        // A rotation keeps what was filled in.
        vm.start(1, draft = DraftRequest(draftId = 50))
        closesUntouched(vm, core)
        assertEquals(draft, core.drafts.getValue(50))
    }

    @Test
    fun aReopenedDraftFormattedIsSaved() {
        // #1986 review: bold or plain-text-only alone changes no text, but is the user's change all the same.
        val core = FakeCore()
        core.drafts[50] = plans()
        val vm = viewModel(core).apply { start(1, draft = DraftRequest(draftId = 50)) }
        vm.setPlainTextOnly(false)
        vm.format(0, 4, InlineFormat.BOLD)
        vm.requestClose()
        assertEquals(ComposeResult.SavedDraft, vm.state.value.result)
        assertNotNull("saved with its formatting", core.drafts.getValue(50).rich)
    }

    @Test
    fun aReopenedDraftMovedToAnotherAccountIsSaved() {
        // #1254 kept by #1986: on a reopened draft, picking another account in From moves the draft.
        val core =
            FakeCore(
                listOf(AccountSummary(1, "ann@example.org", "Ann"), AccountSummary(2, "bea@example.org", "Bea")),
            )
        core.drafts[50] = plans()
        val vm = viewModel(core).apply { start(1, draft = DraftRequest(draftId = 50)) }
        vm.onFromChange(2)
        vm.requestClose()
        assertEquals(ComposeResult.SavedDraft, vm.state.value.result)
        val id = vm.state.value.draftId ?: error("saved")
        assertEquals(2L, core.drafts.getValue(id).accountId)
    }

    @Test
    fun aReopenedDraftWithItsIdentityBccTakenOutIsSaved() {
        val core = identityCore()
        val draft = plans().copy(bcc = listOf("log@example.org"), identity = adminId)
        core.drafts[50] = draft
        val vm = viewModel(core).apply { start(1, draft = DraftRequest(draftId = 50)) }
        assertEquals(setOf("log@example.org"), vm.state.value.identityBcc)
        vm.removeRecipient(RecipientField.BCC, 0)
        vm.requestClose()
        assertEquals(ComposeResult.SavedDraft, vm.state.value.result)
        assertEquals(emptyList<String>(), core.drafts.getValue(50).bcc)
    }

    @Test
    fun anUntouchedReplyWhoseSendFailedIsKeptOnClose() {
        // #1986 review: the failed send's draft is what the person meant to send; closing keeps it.
        val core = FakeCore()
        core.outcome = { throw SendFailure.CannotConnect() }
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        vm.send()
        assertEquals(ComposeError.CANNOT_CONNECT, vm.state.value.error)
        vm.requestClose()
        assertEquals(ComposeResult.SavedDraft, vm.state.value.result)
        assertEquals(1, core.drafts.size)
    }

    @Test
    fun aReopenedDraftEditedAutosavedAndTypedBackIsPutBack() {
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val core = FakeCore()
        core.drafts[50] = plans()
        val vm = viewModel(core).apply { start(1, draft = DraftRequest(draftId = 50)) }
        scheduler.runCurrent()
        vm.onBodyChange("Body, more")
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        assertEquals("Body, more", core.drafts.getValue(50).bodyText)
        vm.onBodyChange("Body")
        vm.requestClose()
        scheduler.runCurrent()
        assertEquals("Body", core.drafts.getValue(50).bodyText)
        assertTrue(core.deleted.isEmpty())
    }

    @Test
    fun aReopenedDraftClearedIsDeleted() {
        val core = FakeCore()
        core.drafts[50] = plans()
        val vm = viewModel(core).apply { start(1, draft = DraftRequest(draftId = 50)) }
        vm.removeRecipient(RecipientField.TO, 0)
        vm.onSubjectChange("")
        vm.onBodyChange("")
        vm.requestClose()
        assertEquals(ComposeResult.Closed, vm.state.value.result)
        assertEquals(listOf(50L), core.deleted)
    }

    @Test
    fun discardOnAnUntouchedReplyClosesWithoutAsking() {
        val core = FakeCore()
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        vm.requestDiscard()
        assertFalse(vm.state.value.confirmingDiscard)
        assertEquals(ComposeResult.Closed, vm.state.value.result)
    }

    @Test
    fun aReopenedDraftClosedWhileItsAutosaveWritesIsPutBack() {
        // #2002 review: the close decided from a state read before the autosave of the undone edit had stored
        // draftWritten, so it closed and left the edit in the draft.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val fake = FakeCore()
        fake.drafts[50] = plans()
        var gate: CompletableDeferred<Unit>? = null
        val core =
            object : ComposeCore by fake {
                override suspend fun saveDraft(
                    draftId: Long?,
                    draft: ComposeDraft,
                ): Long =
                    withContext(NonCancellable) {
                        gate?.await()
                        fake.saveDraft(draftId, draft)
                    }
            }
        val vm = viewModel(core).apply { start(1, draft = DraftRequest(draftId = 50)) }
        scheduler.runCurrent()
        val blocked = CompletableDeferred<Unit>()
        gate = blocked
        vm.onBodyChange("Body, more")
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        vm.onBodyChange("Body")
        vm.requestClose()
        blocked.complete(Unit)
        scheduler.runCurrent()
        assertEquals(ComposeResult.SavedDraft, vm.state.value.result)
        assertEquals("put back", "Body", fake.drafts.getValue(50).bodyText)
    }

    @Test
    fun discardAfterAFailedSendOfAnUntouchedReplyAsks() {
        // #2002 review: the message the send failed on is kept like an edit, so Discard asks before it goes.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val core = FakeCore()
        core.outcome = { throw SendFailure.CannotConnect() }
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        scheduler.runCurrent()
        vm.send()
        scheduler.runCurrent()
        assertNull("no autosave yet", vm.state.value.draftId)
        vm.requestDiscard()
        assertTrue(vm.state.value.confirmingDiscard)
    }

    @Test
    fun discardOnAClearedReplyClosesWithoutAsking() {
        // #2002 review: nothing left is nothing to lose.
        val core = FakeCore()
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        while (vm.state.value.to.chips
                .isNotEmpty()
        ) {
            vm.removeRecipient(RecipientField.TO, 0)
        }
        while (vm.state.value.cc.chips
                .isNotEmpty()
        ) {
            vm.removeRecipient(RecipientField.CC, 0)
        }
        vm.onSubjectChange("")
        vm.onBodyChange("")
        assertFalse(vm.state.value.hasContent)
        vm.requestDiscard()
        assertFalse(vm.state.value.confirmingDiscard)
        assertEquals(ComposeResult.Closed, vm.state.value.result)
    }

    @Test
    fun theIdentityBccTakenOutOfANewMessageIsAnEdit() {
        // #2002 review: a removed chip counts, the identity's own too.
        val core = identityCore()
        val vm = started(core)
        vm.onFromChoice(vm.state.value.fromChoices[1])
        assertEquals(setOf("log@example.org"), vm.state.value.identityBcc)
        assertFalse("a From switch alone is no edit", vm.state.value.edited)
        vm.removeRecipient(RecipientField.BCC, 0)
        assertTrue(vm.state.value.edited)
        vm.requestClose()
        assertEquals(ComposeResult.SavedDraft, vm.state.value.result)
        assertEquals(
            emptyList<String>(),
            core.drafts.values
                .single()
                .bcc,
        )
    }

    @Test
    fun aBlankReopenedDraftEditedAutosavedAndTypedBackKeepsNoEdit() {
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val core = FakeCore()
        core.drafts[50] = plans().copy(to = emptyList(), subject = "", bodyText = "  ")
        val vm = viewModel(core).apply { start(1, draft = DraftRequest(draftId = 50)) }
        scheduler.runCurrent()
        vm.onBodyChange("  x")
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        assertEquals("  x", core.drafts.getValue(50).bodyText)
        vm.onBodyChange("  ")
        vm.requestClose()
        scheduler.runCurrent()
        assertEquals(ComposeResult.Closed, vm.state.value.result)
        assertNull("the undone edit isn't left behind", core.drafts[50]?.bodyText?.takeIf { it.contains("x") })
    }

    @Test
    fun theIdentityBccBackWithItsIdentityIsNoEdit() {
        val vm = started(identityCore())
        vm.onFromChoice(vm.state.value.fromChoices[1])
        vm.removeRecipient(RecipientField.BCC, 0)
        assertTrue(vm.state.value.edited)
        vm.onFromChoice(vm.state.value.fromChoices[0])
        vm.onFromChoice(vm.state.value.fromChoices[1])
        assertEquals(setOf("log@example.org"), vm.state.value.identityBcc)
        assertFalse("its chip is back: nothing differs from what was filled in", vm.state.value.edited)
    }

    @Test
    fun anUntouchedReopenedDraftOfOnlySpacesIsKept() {
        // #2002 review: an untouched reopened draft stays as it was, even one that holds nothing but spaces.
        val core = FakeCore()
        val draft = plans().copy(to = emptyList(), subject = "", bodyText = "  ")
        core.drafts[50] = draft
        val vm = viewModel(core).apply { start(1, draft = DraftRequest(draftId = 50)) }
        assertFalse(vm.state.value.hasContent)
        closesUntouched(vm, core)
        assertEquals(draft, core.drafts.getValue(50))
    }

    @Test
    fun anUntouchedReplyClosedWhileItLoadsLeavesNoDraft() {
        val core = FakeCore().apply { loadGate = CompletableDeferred() }
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        assertTrue(vm.state.value.loadingContent)
        vm.requestClose()
        assertEquals(ComposeResult.Closed, vm.state.value.result)
        vm.reset()
        core.loadGate?.complete(Unit)
        assertTrue(core.saves.isEmpty())
    }

    @Test
    fun aClosedReplyThenANewMessageClosesUntouched() {
        // Rule 123's reset() path: the reply's filled-in content goes with the rest of its state.
        val core = FakeCore()
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        vm.requestClose()
        vm.reset()
        vm.start(1)
        assertEquals(FilledContent(), vm.state.value.filled)
        closesUntouched(vm, core)
    }

    @Test
    fun theSignatureArrivingAfterTypingKeepsTheTypingAnEdit() {
        // Tricky input: what was typed before the signature came is not taken as filled in.
        val core = FakeCore().apply { signatures = mapOf(1L to "Ann") }
        core.signatureGates[1L] = CompletableDeferred()
        val vm = started(core)
        vm.onBodyChange("Hi")
        core.signatureGates.getValue(1L).complete(Unit)
        assertTrue(
            vm.state.value.body
                .startsWith("Hi"),
        )
        assertEquals("\n\n-- \nAnn", vm.state.value.filled.body)
        assertTrue(vm.state.value.edited)
    }

    @Test
    fun aDraftThatCouldntBeSavedIsNotUploaded() {
        val core =
            object : ComposeCore by FakeCore() {
                override suspend fun saveDraft(
                    draftId: Long?,
                    draft: ComposeDraft,
                ): Long = throw DraftFailure.Storage()

                override fun uploadDraftsSoon(accountId: Long): Unit = throw AssertionError("nothing saved to upload")
            }
        val vm = viewModel(core).apply { start(1) }
        vm.onBodyChange("Lost?")
        vm.requestClose()
        assertTrue(vm.state.value.confirmingDiscard)
    }

    /**
     * A core whose [ComposeCore.saveDraft] waits for [gate] and can't be stopped, as the blocking Rust call
     * can't: cancelled meanwhile, it still makes the draft, then throws on return as `withContext(io)` does
     * (unless the caller made it not cancellable, as the fix does).
     */
    private fun blockingSave(
        fake: FakeCore,
        gate: CompletableDeferred<Unit>,
    ) = object : ComposeCore by fake {
        override suspend fun saveDraft(
            draftId: Long?,
            draft: ComposeDraft,
        ): Long {
            val id =
                withContext(NonCancellable) {
                    gate.await()
                    fake.saveDraft(draftId, draft)
                }
            currentCoroutineContext().ensureActive()
            return id
        }
    }

    /** A view model with a recipient and a body, its first autosave inside a blocked save (#1352). */
    private fun midAutosave(
        fake: FakeCore,
        gate: CompletableDeferred<Unit>,
        scheduler: TestCoroutineScheduler,
        settings: FakeAppSettings = FakeAppSettings(),
    ): ComposeViewModel {
        val vm =
            make {
                ComposeViewModel(
                    blockingSave(fake, gate),
                    settings,
                    clock = TestUndoClock(1_000),
                )
            }.apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.onBodyChange("Hi")
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        assertTrue("the save is still blocked", fake.drafts.isEmpty())
        return vm
    }

    @Test
    fun sendDuringAnAutosaveDeletesTheDraftItMade() {
        // #1352: Send while the first autosave is inside saveDraft. The draft it makes must not be left behind.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val fake = FakeCore()
        val gate = CompletableDeferred<Unit>()
        val vm = midAutosave(fake, gate, scheduler)
        vm.send()
        gate.complete(Unit)
        scheduler.runCurrent()
        assertEquals(ComposeResult.Sent(emptyList()), vm.state.value.result)
        assertEquals("Hi", fake.sent?.bodyText)
        assertTrue("no draft is left: ${fake.drafts.keys}", fake.drafts.isEmpty())
        assertEquals(listOf(100L), fake.deleted)
    }

    @Test
    fun closeDuringAnAutosaveKeepsOneDraft() {
        // #1352: Close while the first autosave is inside saveDraft saves into the draft it makes, not a second.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val fake = FakeCore()
        val gate = CompletableDeferred<Unit>()
        val vm = midAutosave(fake, gate, scheduler)
        vm.onBodyChange("Hi there")
        vm.requestClose()
        gate.complete(Unit)
        scheduler.runCurrent()
        assertEquals(ComposeResult.SavedDraft, vm.state.value.result)
        assertEquals(listOf(100L), fake.drafts.keys.toList())
        assertEquals("Hi there", fake.drafts.getValue(100L).bodyText)
    }

    @Test
    fun discardDuringAnAutosaveDeletesTheDraftItMade() {
        // #1352: Discard while the first autosave is inside saveDraft.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val fake = FakeCore()
        val gate = CompletableDeferred<Unit>()
        val vm = midAutosave(fake, gate, scheduler)
        vm.requestDiscard()
        vm.confirmDiscard()
        gate.complete(Unit)
        scheduler.runCurrent()
        assertEquals(ComposeResult.Closed, vm.state.value.result)
        assertTrue("no draft is left: ${fake.drafts.keys}", fake.drafts.isEmpty())
    }

    @Test
    fun clearingThenDiscardingDuringAnAutosaveDeletesTheDraftItMade() {
        // #1352: with every field cleared, Discard closes at once; the draft the running save makes still goes.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val fake = FakeCore()
        val gate = CompletableDeferred<Unit>()
        val vm = midAutosave(fake, gate, scheduler)
        vm.onRecipientInput(RecipientField.TO, "")
        vm.removeRecipient(RecipientField.TO, 0)
        vm.onBodyChange("")
        vm.requestDiscard()
        assertEquals(ComposeResult.Closed, vm.state.value.result)
        gate.complete(Unit)
        scheduler.runCurrent()
        assertTrue("no draft is left: ${fake.drafts.keys}", fake.drafts.isEmpty())
    }

    @Test
    fun scheduleDuringAnAutosaveDeletesTheDraftItMade() {
        // #1352: Schedule send while the first autosave is inside saveDraft.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val fake = FakeCore()
        val gate = CompletableDeferred<Unit>()
        val vm = midAutosave(fake, gate, scheduler)
        vm.schedule(1_900_000_000)
        gate.complete(Unit)
        scheduler.runCurrent()
        assertEquals(1, fake.scheduled.size)
        assertTrue("no draft is left: ${fake.drafts.keys}", fake.drafts.isEmpty())
    }

    @Test
    fun undoSendDuringAnAutosaveDeletesTheDraftItMade() {
        // #1352: with Undo send on, the message goes to the outbox; the draft the running save makes goes.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val fake = FakeCore()
        val gate = CompletableDeferred<Unit>()
        val vm = midAutosave(fake, gate, scheduler, FakeAppSettings(undoSendSeconds = 10))
        vm.send()
        gate.complete(Unit)
        scheduler.runCurrent()
        assertEquals(ComposeResult.Undoable(77, 10, sentAt = 1_000), vm.state.value.result)
        assertTrue("no draft is left: ${fake.drafts.keys}", fake.drafts.isEmpty())
    }

    @Test
    fun aSaveRunningAtResetDoesNotGiveItsDraftToTheNextMessage() {
        // #1352: the save can't be stopped, but its draft belongs to no message once the screen is reset.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val fake = FakeCore()
        val gate = CompletableDeferred<Unit>()
        val vm = midAutosave(fake, gate, scheduler)
        vm.reset()
        vm.start(1)
        gate.complete(Unit)
        scheduler.runCurrent()
        assertNull(vm.state.value.draftId)
        assertTrue("no draft is left: ${fake.drafts.keys}", fake.drafts.isEmpty())
    }

    @Test
    fun aFailedSendDuringAnAutosaveSavesTheMessageAgain() {
        // #1352: the save running at Send deletes its draft; the send then fails and the message stays on
        // screen. It must be kept as a draft again, not only on screen.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val fake = FakeCore().apply { outcome = { throw SendFailure.CannotConnect() } }
        val gate = CompletableDeferred<Unit>()
        val vm = midAutosave(fake, gate, scheduler)
        vm.send()
        gate.complete(Unit)
        scheduler.runCurrent()
        assertNull(vm.state.value.result)
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        val (id, draft) = fake.drafts.entries.single()
        assertEquals("Hi", draft.bodyText)
        assertEquals(id, vm.state.value.draftId)
    }

    @Test
    fun aCloseHeldUpPastItsMessageLeavesTheNextOneAlone() {
        // #1352 review: Close waits behind the running save; the message is discarded and the next one
        // started before it gets its turn. It must not save, close or question the next message.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val fake = FakeCore()
        val gate = CompletableDeferred<Unit>()
        val vm = midAutosave(fake, gate, scheduler)
        vm.requestClose()
        vm.requestDiscard()
        vm.confirmDiscard()
        assertEquals(ComposeResult.Closed, vm.state.value.result)
        vm.reset()
        vm.start(1)
        vm.onBodyChange("Next")
        gate.complete(Unit)
        scheduler.runCurrent()
        val next = vm.state.value
        assertNull(next.result)
        assertNull(next.draftId)
        assertFalse(next.confirmingDiscard)
        assertTrue("no draft is left: ${fake.drafts.keys}", fake.drafts.isEmpty())
    }

    @Test
    fun sendingDeletesTheDraft() {
        val core = FakeCore()
        val vm = started(core)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.requestClose()
        val id = core.drafts.keys.single()
        val again = viewModel(core).apply { start(1, draft = DraftRequest(draftId = id)) }
        again.send()
        assertEquals(ComposeResult.Sent(emptyList()), again.state.value.result)
        assertEquals(listOf(id), core.deleted)
    }

    @Test
    fun aDraftsFolderMessageOpensAsADraft() {
        val core = FakeCore()
        val vm = viewModel(core)
        vm.start(1, draft = DraftRequest(messageId = 55))
        val state = vm.state.value
        assertEquals(7L, state.draftId)
        assertEquals(listOf("bob@example.net"), state.to.chips.map { it.email })
        assertEquals(listOf("carol@example.com"), state.bcc.chips.map { it.email })
        assertTrue(state.showCcBcc)
        assertEquals("Old", state.subject)
        assertEquals("Body", state.body)
        // Rotation doesn't reload over the user's typing.
        vm.onBodyChange("Edited")
        vm.start(1, draft = DraftRequest(messageId = 55))
        assertEquals("Edited", vm.state.value.body)
    }

    @Test
    fun fromPickerOnlyWithSeveralAccountsAndKeepsTheChoice() {
        val core = FakeCore()
        val vm = started(core)
        assertFalse(vm.state.value.showFromPicker)
        assertEquals(1L, vm.state.value.fromAccountId)

        core.accounts = listOf(AccountSummary(1, "ann@example.org", "Ann"), AccountSummary(2, "ann@example.net", ""))
        val vm2 = viewModel(core).apply { start(2) }
        assertTrue(vm2.state.value.showFromPicker)
        assertEquals(2L, vm2.state.value.fromAccountId)
        vm2.onFromChange(1)
        vm2.start(2)
        assertEquals("starting again (rotation) keeps the choice", 1L, vm2.state.value.fromAccountId)

        val vm3 = viewModel(core).apply { start(99) }
        assertEquals("an unknown account falls back to the first", 1L, vm3.state.value.fromAccountId)
    }

    @Test
    fun aClosedComposeLeavesNoSenderForTheNextOne() {
        // #1981: closing a reply from account 2 cleared Compose's arguments while the screen faded out, which
        // started the reset message again From 2; the next Compose, opened from account 1, kept that sender.
        val ann = AccountSummary(1, "ann@example.org", "Ann")
        val core = FakeCore(accounts = listOf(ann, AccountSummary(2, "ann@example.net", "")))
        val vm = viewModel(core)
        vm.start(2, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"), session = 1)
        assertEquals(2L, vm.state.value.fromAccountId)
        vm.reset()
        // The closing screen, its arguments cleared, starts its session again.
        vm.start(2, session = 1)
        assertNull("a closed session picks no sender", vm.state.value.fromAccountId)
        vm.start(1, session = 2)
        assertEquals("the next message starts From the account on screen", 1L, vm.state.value.fromAccountId)
        vm.start(1, session = 2)
        assertEquals("starting it again (rotation) keeps it", 1L, vm.state.value.fromAccountId)
    }

    @Test
    fun aShareOrMailLinkAfterAClosedComposeStartsFromTheAccountOnScreen() {
        // #1981, item 4: a share (#1341) or a mail link opened after a Compose on another account starts From the
        // account shown, and a hand-picked From in it survives a rotation.
        val ann = AccountSummary(1, "ann@example.org", "Ann")
        val core = FakeCore(accounts = listOf(ann, AccountSummary(2, "ann@example.net", "")))
        val vm = viewModel(core)
        vm.start(1, prefill = ComposePrefill(to = "bob@example.net"), session = 1)
        vm.reset()
        vm.start(1, session = 1)
        val share = ComposePrefill(to = "", body = "Shared text", signature = true)
        vm.start(2, prefill = share, session = 2)
        assertEquals("a share starts From the account shown", 2L, vm.state.value.fromAccountId)
        vm.onFromChange(1)
        vm.start(2, prefill = share, session = 2)
        assertEquals("a rotation keeps the From picked by hand", 1L, vm.state.value.fromAccountId)
        vm.reset()
        vm.start(2, session = 2)
        vm.start(2, prefill = ComposePrefill(to = "bob@example.net"), session = 3)
        assertEquals("a mail link starts From the account shown", 2L, vm.state.value.fromAccountId)
    }

    @Test
    fun anAccountListArrivingAfterTheCloseLeavesNoSenderForTheNextOne() {
        // #1981 self-review: Compose closed before its account list arrived, and the late list then picked the first
        // account that can send for the next message, which kept it.
        val ann = AccountSummary(1, "ann@example.org", "Ann")
        val core = FakeCore(accounts = listOf(ann, AccountSummary(3, "bea@example.org", "Bea")))
        val gate = CompletableDeferred<Unit>()
        core.accountsGate = gate
        val vm = viewModel(core)
        vm.start(3, session = 1)
        vm.reset()
        gate.complete(Unit)
        assertNull("the closed message's list picks no sender", vm.state.value.fromAccountId)
        core.accountsGate = null
        vm.start(3, session = 2)
        assertEquals(3L, vm.state.value.fromAccountId)
    }

    @Test
    fun anOlderAccountListArrivingLastIsDropped() {
        // #1983 review: two starts in one message (a rotation), the first one's read slower; a removed account came
        // back into the picker from it.
        val ann = AccountSummary(1, "ann@example.org", "Ann")
        val core = FakeCore(accounts = listOf(ann, AccountSummary(3, "bea@example.org", "Bea")))
        val gate = CompletableDeferred<Unit>()
        core.accountsGate = gate
        val vm = viewModel(core)
        vm.start(1, session = 1)
        core.accountsGate = null
        core.accounts = listOf(ann)
        vm.start(1, session = 1)
        gate.complete(Unit)
        assertEquals("the newest list stays", listOf(ann), vm.state.value.accounts)
        assertEquals(1L, vm.state.value.fromAccountId)
    }

    /** A saved draft to reopen. */
    private fun aSavedDraft() =
        ComposeDraft(
            1,
            listOf("bob@example.net"),
            emptyList(),
            emptyList(),
            "Plans",
            "Body",
            priority = Priority.NORMAL,
        )

    /** Two accounts, 1 and 2, as for an account switch with Compose open (#1989). */
    private fun twoAccounts() =
        FakeCore(
            accounts = listOf(AccountSummary(1, "ann@example.org", "Ann"), AccountSummary(2, "ann@example.net", "")),
        )

    @Test
    fun aComposeLeftOpenOnAnotherAccountIsSavedThereAndTheNextStartsClean() {
        // #1989: the account changed while Compose was open, so its screen left without closing it; the next Compose,
        // on account 2, kept account 1's From and text.
        val core = twoAccounts()
        val vm = viewModel(core)
        vm.start(1, session = 1)
        vm.onRecipientInput(RecipientField.TO, "ann@example.org")
        vm.onBodyChange("hi")
        vm.start(2, session = 2)
        val s = vm.state.value
        assertEquals("From is the account on screen", 2L, s.fromAccountId)
        assertTrue(s.to.isEmpty)
        assertEquals("", s.body)
        assertNull(s.draftId)
        val (draftId, saved) = core.saves.single()
        assertNull(draftId)
        assertEquals(1L, saved.accountId)
        assertEquals(listOf("ann@example.org"), saved.to)
        assertEquals("hi", saved.bodyText)
        assertTrue("its draft goes to the server soon", 1L in core.uploadsSoon)
    }

    @Test
    fun aReplyOnAnotherAccountNeverWritesOverTheDraftLeftOpen() {
        // #1989: a reply opened on account 2 after Compose was left open on account 1 kept 1's draftId, and its first
        // autosave wrote the reply over 1's saved draft.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val core = twoAccounts().apply { nextDraftId = 7 }
        val vm = viewModel(core)
        vm.start(1, session = 1)
        vm.onRecipientInput(RecipientField.TO, "ann@example.org")
        vm.onBodyChange("hi")
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        assertEquals(7L, vm.state.value.draftId)
        vm.start(2, reply = ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"), session = 2)
        scheduler.runCurrent()
        assertTrue(
            vm.state.value.body
                .contains("Noon?"),
        )
        assertTrue("the reply has no draft yet", vm.state.value.draftId == null)
        vm.onBodyChange("Yes. " + vm.state.value.body)
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        assertTrue(
            "no save into draft 7 with the reply: ${core.saves}",
            core.saves.none { (id, d) -> id == 7L && d.bodyText != "hi" },
        )
        assertEquals("hi", core.drafts.getValue(7).bodyText)
        assertEquals(1L, core.drafts.getValue(7).accountId)
        val reply = vm.state.value.draftId
        assertTrue("the reply is a draft of its own: $reply", reply != null && reply != 7L)
        assertTrue(
            core.drafts
                .getValue(checkNotNull(reply))
                .bodyText
                .startsWith("Yes. "),
        )
    }

    @Test
    fun aReplyNeverTakesOverAnotherMessagesDraft() {
        // #1989, defence in depth: even with no session to tell the messages apart, a reply starts with no draftId.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val core = twoAccounts().apply { nextDraftId = 7 }
        val vm = viewModel(core)
        vm.start(1)
        vm.onBodyChange("hi")
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        assertEquals(7L, vm.state.value.draftId)
        vm.start(2, reply = ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        scheduler.runCurrent()
        val s = vm.state.value
        assertNull(s.draftId)
        assertNull(s.openedDraft)
        assertEquals("m2@example.net", s.inReplyTo)
        vm.onBodyChange("Yes. " + s.body)
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        assertEquals("hi", core.drafts.getValue(7).bodyText)
        assertTrue(vm.state.value.draftId != 7L)
    }

    @Test
    fun aMailLinkNeverTakesOverAnotherMessagesDraft() {
        // #1989, defence in depth: the prefill branch of start() starts with no draftId either.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val core = twoAccounts().apply { nextDraftId = 7 }
        val vm = viewModel(core)
        vm.start(1)
        vm.onBodyChange("hi")
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        assertEquals(7L, vm.state.value.draftId)
        vm.start(1, prefill = ComposePrefill(to = "bob@example.net", subject = "Hello"))
        assertNull(vm.state.value.draftId)
        assertNull(vm.state.value.inReplyTo)
        vm.onBodyChange("Text")
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        assertEquals("hi", core.drafts.getValue(7).bodyText)
    }

    @Test
    fun anUnsubscribeEditOfAnotherAccountsMessageStartsFromThatAccount() {
        // #1856 item 5 (guard): the unsubscribe dialog's Edit and the compose fallback hand compose a prefill with
        // the message's account (#1785); it starts From that account, with its default identity, not the screen's.
        val core =
            FakeCore(
                accounts =
                    listOf(
                        AccountSummary(1, "ann@example.org", "Ann"),
                        AccountSummary(2, "bo@example.net", "Bo"),
                    ),
            ).apply {
                defaultIdentities = mapOf(1L to annId, 2L to boId)
            }
        val vm = viewModel(core)
        vm.start(1, prefill = ComposePrefill("unsub@lists.example.org", "stop", "remove me", accountId = 2))
        assertEquals(2L, vm.state.value.fromAccountId)
        assertEquals(boId, vm.state.value.identity)
    }

    @Test
    fun anEmptyComposeLeftOpenSavesNothing() {
        // #1989: nothing typed on account 1, so the switch keeps nothing, and the next Compose is From 2.
        val core = twoAccounts()
        val vm = viewModel(core)
        vm.start(1, session = 1)
        vm.start(2, session = 2)
        assertTrue("no save: ${core.saves}", core.saves.isEmpty())
        assertEquals(2L, vm.state.value.fromAccountId)
    }

    @Test
    fun anUntouchedReplyLeftOpenSavesNothing() {
        // #1986 with #1989: an account switch kept an untouched reply as a "Re: …" draft, which Close no longer does.
        val core = twoAccounts()
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"), session = 1)
        assertTrue(vm.state.value.hasContent)
        vm.start(2, session = 2)
        assertTrue("no save: ${core.saves}", core.saves.isEmpty())
        assertTrue("no delete: ${core.deleted}", core.deleted.isEmpty())
        assertEquals(2L, vm.state.value.fromAccountId)
    }

    @Test
    fun aTypedReplyLeftOpenIsStillSaved() {
        val core = twoAccounts()
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"), session = 1)
        vm.onBodyChange("Thanks!\n\n" + vm.state.value.body)
        vm.start(2, session = 2)
        // The reply's own account is the fake message's; what matters is that the typing is kept.
        assertTrue(
            "the typing is kept: ${core.saves}",
            core.saves
                .single()
                .second.bodyText
                .startsWith("Thanks!"),
        )
        assertEquals("", vm.state.value.body)
    }

    @Test
    fun aRotationKeepsTheMessageAndSavesNothing() {
        // #1989: a rotation starts the same session again; it is the same message.
        val core = twoAccounts()
        val vm = viewModel(core)
        vm.start(1, session = 1)
        vm.onRecipientInput(RecipientField.TO, "ann@example.org")
        vm.onBodyChange("hi")
        vm.start(1, session = 1)
        val s = vm.state.value
        assertEquals(1L, s.fromAccountId)
        assertEquals("ann@example.org", s.to.input)
        assertEquals("hi", s.body)
        assertTrue("no save: ${core.saves}", core.saves.isEmpty())
    }

    @Test
    fun aSendFailingAfterTheSwitchKeepsTheLeftMessageAsADraftAndLeavesTheNextAlone() {
        // #1989 self-review: a send still running when the screen left landed its failure on the next message.
        val core = twoAccounts()
        val gate = CompletableDeferred<Unit>()
        core.outcome = {
            gate.await()
            throw SendFailure.CannotConnect()
        }
        val vm = viewModel(core)
        vm.start(1, session = 1)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.onBodyChange("Noon?")
        vm.send()
        assertTrue(vm.state.value.sending)
        vm.start(2, session = 2)
        assertTrue("nothing saved while it may still go", core.saves.isEmpty())
        gate.complete(Unit)
        val s = vm.state.value
        assertNull("the failure is not the next message's", s.error)
        assertFalse(s.sending)
        assertNull(s.result)
        assertEquals(2L, s.fromAccountId)
        assertEquals("", s.body)
        assertNull("the next message gets no draft from it", s.draftId)
        val (draftId, saved) = core.saves.single()
        assertNull(draftId)
        assertEquals(1L, saved.accountId)
        assertEquals(listOf("bob@example.net"), saved.to)
        assertEquals("Noon?", saved.bodyText)
        assertTrue(1L in core.uploadsSoon)
    }

    @Test
    fun aSendEndingAfterTheSwitchNeverClosesTheNextMessage() {
        // #1989 self-review: a send's Sent landed on the next message, whose screen then closed.
        val core = twoAccounts()
        val gate = CompletableDeferred<Unit>()
        core.outcome = {
            gate.await()
            SendResult(emptyList())
        }
        val vm = viewModel(core)
        vm.start(1, session = 1)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.send()
        vm.start(2, session = 2)
        vm.onBodyChange("Next")
        gate.complete(Unit)
        val s = vm.state.value
        assertNull(s.result)
        assertFalse(s.sending)
        assertEquals("Next", s.body)
        assertEquals(1L, core.sent?.accountId)
        assertTrue("a sent message is not kept as a draft", core.saves.isEmpty())
    }

    /** A view model of [core] that hands the outcomes of left messages to [left] (#1997). */
    private fun leftViewModel(
        core: ComposeCore,
        left: ComposeLeftResults,
        clock: UndoClock = UndoClock { 0 },
        undoSendSeconds: Int = 0,
    ) = make {
        ComposeViewModel(core, FakeAppSettings(undoSendSeconds = undoSendSeconds), clock = clock, leftResults = left)
    }

    private fun ComposeLeftResults.results() = pending.value.map { it.result }

    @Test
    fun aSendEndingAfterTheSwitchIsHandedToTheHost() {
        // #1997: the Sent of a message whose screen left was dropped, so a rejected recipient was never named.
        val core = twoAccounts()
        val gate = CompletableDeferred<Unit>()
        core.outcome = {
            gate.await()
            SendResult(listOf("x@example.net"))
        }
        val left = ComposeLeftResults()
        val vm = leftViewModel(core, left)
        vm.start(1, session = 1)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.send()
        vm.start(2, session = 2)
        gate.complete(Unit)
        assertEquals(listOf<ComposeResult>(ComposeResult.Sent(listOf("x@example.net"))), left.results())
        assertNull("the next message's result stays empty", vm.state.value.result)
    }

    @Test
    fun aQueuedSendAfterTheSwitchIsHandedToTheHost() {
        val core = twoAccounts()
        val gate = CompletableDeferred<Unit>()
        core.outcome = {
            gate.await()
            SendResult(emptyList(), queued = true)
        }
        val left = ComposeLeftResults()
        val vm = leftViewModel(core, left)
        vm.start(1, session = 1)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.send()
        vm.start(2, session = 2)
        gate.complete(Unit)
        assertEquals(listOf<ComposeResult>(ComposeResult.Queued), left.results())
        assertNull(vm.state.value.result)
    }

    @Test
    fun anUndoableSendAfterTheSwitchOffersItsUndoWithTheTimeTakenBeforeTheCall() {
        // #1997: sentAt is read before the call, as for a message still on screen.
        val core = twoAccounts()
        val gate = CompletableDeferred<Unit>()
        core.queueGate = gate
        val clock = TestUndoClock(1_000)
        val left = ComposeLeftResults()
        val vm = leftViewModel(core, left, clock, undoSendSeconds = 10)
        vm.start(1, session = 1)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.send()
        vm.start(2, session = 2)
        clock.now = 3_000
        gate.complete(Unit)
        assertEquals(listOf<ComposeResult>(ComposeResult.Undoable(77, 10, sentAt = 1_000)), left.results())
        assertNull(vm.state.value.result)
    }

    @Test
    fun aScheduleEndingAfterTheSwitchIsHandedToTheHost() {
        // #1997 rule 72: schedule() had the same drop.
        val core = twoAccounts()
        val gate = CompletableDeferred<Unit>()
        core.queueGate = gate
        val left = ComposeLeftResults()
        val vm = leftViewModel(core, left)
        vm.start(1, session = 1)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.schedule(1_900_000_000)
        vm.start(2, session = 2)
        gate.complete(Unit)
        assertEquals(listOf<ComposeResult>(ComposeResult.Scheduled(1_900_000_000)), left.results())
        assertNull(vm.state.value.result)
    }

    @Test
    fun aResultLeftOnTheScreenAtTheSwitchIsHandedToTheHost() {
        // #1997: finishLeft() reset a result the screen never handled.
        val left = ComposeLeftResults()
        val vm = leftViewModel(twoAccounts(), left)
        vm.start(1, session = 1)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.send()
        assertEquals(ComposeResult.Sent(emptyList()), vm.state.value.result)
        vm.start(2, session = 2)
        assertEquals(listOf<ComposeResult>(ComposeResult.Sent(emptyList())), left.results())
        assertNull(vm.state.value.result)
    }

    @Test
    fun aFailedSendAfterTheSwitchHandsNothingToTheHost() {
        // #1997: its draft is kept (#1989); no snackbar, and the next message is untouched.
        val core = twoAccounts()
        val gate = CompletableDeferred<Unit>()
        core.outcome = {
            gate.await()
            throw SendFailure.CannotConnect()
        }
        val left = ComposeLeftResults()
        val vm = leftViewModel(core, left)
        vm.start(1, session = 1)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.send()
        vm.start(2, session = 2)
        gate.complete(Unit)
        assertTrue(left.results().isEmpty())
        assertEquals(1, core.saves.size)
        assertNull(vm.state.value.result)
    }

    @Test
    fun twoLeftMessagesInARowAreHandedOverInOrder() {
        val left = ComposeLeftResults()
        left.post(ComposeResult.Queued)
        left.post(ComposeResult.Sent(listOf("y@example.net")))
        assertEquals(listOf(ComposeResult.Queued, ComposeResult.Sent(listOf("y@example.net"))), left.results())
        left.shown(left.pending.value.first())
        assertEquals(listOf<ComposeResult>(ComposeResult.Sent(listOf("y@example.net"))), left.results())
    }

    /** [nextLeftOutcome] at time 0, with Compose closed, unless named. */
    private fun next(
        queue: List<LeftOutcome>,
        noticeShowing: Boolean = false,
        undoOffered: Boolean = false,
        composing: Boolean = false,
        now: Long = 0,
    ) = nextLeftOutcome(queue, noticeShowing, undoOffered, composing, now)

    @Test
    fun theHostSaysAnOutcomeOnlyOnceTheOneBeforeItIsGone() {
        val queue =
            listOf(
                LeftOutcome(ComposeResult.Undoable(1, 10, 0), 1),
                LeftOutcome(ComposeResult.Queued, 2),
            )
        assertEquals(LeftSaying(queue[0], queue[0].result), next(queue, noticeShowing = true))
        assertNull(next(queue, undoOffered = true))
        assertEquals(LeftSaying(queue[1], ComposeResult.Queued), next(queue.drop(1), undoOffered = true))
        assertNull(next(queue.drop(1), noticeShowing = true))
        assertNull(next(emptyList()))
    }

    @Test
    fun aLeftNoticeWaitsWhileComposeIsOpenButAnUndoDoesNot() {
        // #2853 review: a notice set while Compose is open was replaced by that Compose's own result, unseen.
        val notice = listOf(LeftOutcome(ComposeResult.Sent(listOf("x@example.net")), 1))
        assertNull(next(notice, composing = true))
        assertEquals(LeftSaying(notice[0], notice[0].result), next(notice))
        // Undo's snackbar shows over Compose.
        val undo = listOf(LeftOutcome(ComposeResult.Undoable(1, 10, 0), 2))
        assertEquals(LeftSaying(undo[0], undo[0].result), next(undo, composing = true, now = 1_000))
        assertNull("one Undo at a time", next(undo, composing = true, undoOffered = true, now = 1_000))
    }

    @Test
    fun anUndoGoesAheadOfANoticeHeldWhileComposeIsOpen() {
        // #2853 self-review: [Sent, Undoable] while writing the next message: the Undo ran out behind the notice.
        val queue =
            listOf(
                LeftOutcome(ComposeResult.Sent(emptyList()), 1),
                LeftOutcome(ComposeResult.Undoable(1, 10, sentAt = 0), 2),
            )
        assertEquals(LeftSaying(queue[1], queue[1].result), next(queue, composing = true, now = 1_000))
        // Run out: a notice, held like the one before it.
        assertNull(next(queue, composing = true, now = 20_000))
    }

    @Test
    fun anExpiredUndoIsSaidAsSentAndWaitsLikeANotice() {
        // #2853 review: [Sent(rejected), expired Undoable] shows both. The Undo's window closed while it waited, so
        // it is a notice, and it waits for the "sent partly" one rather than replacing it.
        val queue =
            listOf(
                LeftOutcome(ComposeResult.Sent(listOf("x@example.net")), 1),
                LeftOutcome(ComposeResult.Undoable(1, 10, sentAt = 0), 2),
            )
        assertEquals(LeftSaying(queue[0], queue[0].result), next(queue, now = 20_000))
        val rest = queue.drop(1)
        assertNull("the first notice is still up", next(rest, noticeShowing = true, now = 20_000))
        assertEquals(LeftSaying(rest[0], ComposeResult.Sent(emptyList())), next(rest, now = 20_000))
        // Still in its window: offered for Undo, whatever notice is up.
        assertEquals(LeftSaying(rest[0], rest[0].result), next(rest, noticeShowing = true, now = 5_000))
    }

    @Test
    fun everySendOutcomeIsSaidAndNothingElse() {
        // #2853 review: QueuedLocked (#2928) was left out, so "queued until unlocked" was never said.
        assertTrue(ComposeResult.Sent(emptyList()).isSendOutcome())
        assertTrue(ComposeResult.Queued.isSendOutcome())
        assertTrue(ComposeResult.QueuedLocked.isSendOutcome())
        assertTrue(ComposeResult.Undoable(1, 10, 0).isSendOutcome())
        assertTrue(ComposeResult.Scheduled(1).isSendOutcome())
        assertFalse(ComposeResult.Closed.isSendOutcome())
        assertFalse(ComposeResult.SavedDraft.isSendOutcome())
        assertFalse(ComposeResult.LeftWithoutFiles(true).isSendOutcome())
        assertFalse(ComposeResult.LeftWithoutFiles(false).isSendOutcome())
    }

    @Test
    fun aQueuedLockedResultLeftOnTheScreenIsHandedToTheHost() {
        // #2853 review: finishLeft() filtered it out.
        val core = twoAccounts()
        core.outcome = { SendResult(emptyList(), queued = true, queuedReason = QueuedReason.SECRETS_UNAVAILABLE) }
        val left = ComposeLeftResults()
        val vm = leftViewModel(core, left)
        vm.start(1, session = 1)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.send()
        assertEquals(ComposeResult.QueuedLocked, vm.state.value.result)
        vm.start(2, session = 2)
        assertEquals(listOf<ComposeResult>(ComposeResult.QueuedLocked), left.results())
    }

    @Test
    fun aSendEndingAfterItsScreenWentIsSaidWithoutAnotherCompose() {
        // #2853 review: with no start() after the switch, the outcome waited for the next Compose, past its Undo.
        val core = twoAccounts()
        val gate = CompletableDeferred<Unit>()
        core.outcome = {
            gate.await()
            SendResult(listOf("x@example.net"))
        }
        val left = ComposeLeftResults()
        val vm = leftViewModel(core, left)
        vm.start(1, session = 1)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.send()
        vm.screenGone(1)
        gate.complete(Unit)
        assertEquals(listOf<ComposeResult>(ComposeResult.Sent(listOf("x@example.net"))), left.results())
        assertNull(vm.state.value.result)
        // The next Compose starts clean and hands nothing over again.
        vm.start(2, session = 2)
        assertEquals(1, left.results().size)
    }

    @Test
    fun theScreenOfASendThatWentClosesIfItComesBack() {
        // #2853 self-review: a home kept behind Add account gives the same session back; it was blank, no sender.
        val core = twoAccounts()
        val gate = CompletableDeferred<Unit>()
        core.outcome = {
            gate.await()
            SendResult(emptyList())
        }
        val left = ComposeLeftResults()
        val vm = leftViewModel(core, left)
        vm.start(1, session = 1)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.send()
        vm.screenGone(1)
        vm.start(1, session = 1)
        assertEquals(ComposeResult.Closed, vm.state.value.result)
        vm.reset()
        gate.complete(Unit)
        assertEquals(listOf<ComposeResult>(ComposeResult.Sent(emptyList())), left.results())
        // Once closed, that session is not opened again.
        vm.start(1, session = 1)
        assertNull(vm.state.value.result)
    }

    @Test
    fun aMessageStillBeingWrittenStaysWhenItsScreenGoes() {
        // #2853 review: only a send is ended there; a home kept behind Add account gives the same session back.
        val left = ComposeLeftResults()
        val vm = leftViewModel(twoAccounts(), left)
        vm.start(1, session = 1)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.screenGone(1)
        vm.start(1, session = 1)
        // Not reset: a closed session is not started again, and would have no sender.
        assertEquals(1L, vm.state.value.fromAccountId)
        assertEquals("bob@example.net", vm.state.value.to.input)
        assertTrue(left.results().isEmpty())
    }

    @Test
    fun anOldScreenGoingAfterTheNextOneOpenedChangesNothing() {
        // A screen fading out after its message closed is disposed once the next Compose has started.
        val core = twoAccounts()
        val gate = CompletableDeferred<Unit>()
        core.outcome = {
            gate.await()
            SendResult(emptyList())
        }
        val left = ComposeLeftResults()
        val vm = leftViewModel(core, left)
        vm.start(1, session = 1)
        vm.reset()
        vm.start(1, session = 2)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.send()
        vm.screenGone(1)
        gate.complete(Unit)
        assertTrue(left.results().isEmpty())
        assertEquals(ComposeResult.Sent(emptyList()), vm.state.value.result)
    }

    @Test
    fun aSaveRunningAtTheSwitchKeepsOneDraftOfTheLeftMessage() {
        // #1989, tricky input: the first autosave is inside saveDraft when the next session starts. The left message
        // ends up in one draft, the one that save makes, and the next message never gets its id.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val fake = twoAccounts()
        val gate = CompletableDeferred<Unit>()
        val vm = make { ComposeViewModel(blockingSave(fake, gate), FakeAppSettings()) }
        vm.start(1, session = 1)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.onBodyChange("Hi")
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        assertTrue("the save is still blocked", fake.drafts.isEmpty())
        vm.onBodyChange("Hi there")
        vm.start(2, session = 2)
        gate.complete(Unit)
        scheduler.runCurrent()
        assertNull(vm.state.value.draftId)
        assertEquals(2L, vm.state.value.fromAccountId)
        val (id, draft) = fake.drafts.entries.single()
        assertEquals(100L, id)
        assertEquals("Hi there", draft.bodyText)
        assertEquals(1L, draft.accountId)
        assertTrue("nothing deleted: ${fake.deleted}", fake.deleted.isEmpty())
    }

    /** A view model on account 1 of [core], session 1, whose first autosave has made draft 100 of "Hi". */
    private fun savedOnce(
        core: ComposeCore,
        scheduler: TestCoroutineScheduler,
    ) = viewModel(core).apply {
        start(1, session = 1)
        onRecipientInput(RecipientField.TO, "bob@example.net")
        onBodyChange("Hi")
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        assertEquals(100L, state.value.draftId)
    }

    @Test
    fun anEmptiedMessageLeftOpenHasItsDraftDeleted() {
        // #1989 self-review: emptied, then left, its draft stayed in Drafts with the old text; Close deletes it.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val core = twoAccounts()
        val vm = savedOnce(core, scheduler)
        vm.onRecipientInput(RecipientField.TO, "")
        vm.onBodyChange("")
        core.uploadsSoon.clear()
        vm.start(2, session = 2)
        scheduler.runCurrent()
        assertEquals(listOf(100L), core.deleted)
        assertEquals("nothing saved after the first", 1, core.saves.size)
        assertTrue("the delete goes to the server soon", 1L in core.uploadsSoon)
        assertNull(vm.state.value.draftId)
    }

    @Test
    fun aLeftDraftGoneMeanwhileIsSavedAsANewDraft() {
        // #1998 review: the draftId can be stale (moved by a save that ran past a failed send), and NotFound can't
        // tell that from a delete in Drafts. Losing the typed text is worse, so the left message is kept as new.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val core = twoAccounts()
        val vm = savedOnce(core, scheduler)
        core.drafts.remove(100L)
        vm.start(2, session = 2)
        scheduler.runCurrent()
        assertEquals(
            "tried in place, then as new: ${core.saves}",
            listOf(null, 100L, null),
            core.saves.map { it.first },
        )
        assertEquals(
            "Hi",
            core.drafts.values
                .single()
                .bodyText,
        )
        assertNull(vm.state.value.error)
    }

    @Test
    fun aSendFailingAfterTheSwitchNeverWritesIntoTheDraftTheNextMessageOpened() {
        // #1998 self-review: the next message reopened the sending message's draft; the failed send wrote over it.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val core = twoAccounts()
        val gate = CompletableDeferred<Unit>()
        core.outcome = {
            gate.await()
            throw SendFailure.CannotConnect()
        }
        val vm = savedOnce(core, scheduler)
        vm.onBodyChange("Hi, sent")
        vm.send()
        vm.start(1, draft = DraftRequest(draftId = 100), session = 2)
        scheduler.runCurrent()
        assertEquals(100L, vm.state.value.draftId)
        gate.complete(Unit)
        scheduler.runCurrent()
        assertEquals("Hi", core.drafts.getValue(100).bodyText)
        assertEquals(
            listOf("Hi", "Hi, sent"),
            core.drafts.values
                .map { it.bodyText }
                .sorted(),
        )
        assertNull(vm.state.value.error)
    }

    @Test
    fun backWhileADraftLoadsNeverDeletesIt() {
        // #1998 self-review: the load held the save lock, so Back waited for it and then deleted the draft it loaded.
        val core = FakeCore().apply { loadGate = CompletableDeferred() }
        core.drafts[50] = aSavedDraft()
        val vm = viewModel(core).apply { start(1, draft = DraftRequest(draftId = 50)) }
        assertTrue(vm.state.value.loadingContent)
        vm.requestClose()
        core.loadGate?.complete(Unit)
        assertTrue("nothing deleted: ${core.deleted}", core.deleted.isEmpty())
        assertTrue(50L in core.drafts)
    }

    @Test
    fun aRotationDuringASendKeepsItsOutcome() {
        // #1998 review: a rotation starts the same session again; it took the send's outcome as the next message's,
        // so the screen stayed on "sending".
        val core = twoAccounts()
        val gate = CompletableDeferred<Unit>()
        core.outcome = {
            gate.await()
            SendResult(emptyList())
        }
        val vm = viewModel(core)
        vm.start(1, session = 1)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.send()
        vm.start(1, session = 1)
        gate.complete(Unit)
        assertFalse(vm.state.value.sending)
        assertEquals(ComposeResult.Sent(emptyList()), vm.state.value.result)
    }

    @Test
    fun aRotationDuringAFailingSendShowsTheErrorAndMakesNoSecondDraft() {
        val core = twoAccounts()
        val gate = CompletableDeferred<Unit>()
        core.outcome = {
            gate.await()
            throw SendFailure.CannotConnect()
        }
        val vm = viewModel(core)
        vm.start(1, session = 1)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.onBodyChange("Noon?")
        vm.send()
        vm.start(1, session = 1)
        gate.complete(Unit)
        val s = vm.state.value
        assertFalse(s.sending)
        assertNotNull("the failure is shown on the message", s.error)
        assertEquals("Noon?", s.body)
        assertTrue("not copied into a draft while on screen: ${core.saves}", core.saves.isEmpty())
    }

    @Test
    fun aRotationDuringADiscardStillCloses() {
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val fake = twoAccounts()
        val gate = CompletableDeferred<Unit>()
        val core =
            object : ComposeCore by fake {
                override suspend fun deleteDraft(draftId: Long) {
                    gate.await()
                    fake.deleteDraft(draftId)
                }
            }
        val vm = savedOnce(core, scheduler)
        vm.requestDiscard()
        vm.confirmDiscard()
        vm.start(1, session = 1)
        gate.complete(Unit)
        scheduler.runCurrent()
        assertEquals(ComposeResult.Closed, vm.state.value.result)
        assertTrue(fake.drafts.isEmpty())
    }

    @Test
    fun theLeftDraftReopenedAtOnceShowsWhatWasLeft() {
        // #1998 review: reopened before the left message's save landed, it loaded the older text, and its autosave
        // then wrote over what was left.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val fake = twoAccounts()
        var gate: CompletableDeferred<Unit>? = null
        val core =
            object : ComposeCore by fake {
                override suspend fun saveDraft(
                    draftId: Long?,
                    draft: ComposeDraft,
                ): Long {
                    gate?.let { withContext(NonCancellable) { it.await() } }
                    return fake.saveDraft(draftId, draft)
                }
            }
        val vm = savedOnce(core, scheduler)
        val held = CompletableDeferred<Unit>().also { gate = it }
        vm.onBodyChange("Hi there")
        vm.start(1, draft = DraftRequest(draftId = 100), session = 2)
        scheduler.runCurrent()
        held.complete(Unit)
        scheduler.runCurrent()
        assertEquals("Hi there", vm.state.value.body)
        assertEquals("Hi there", fake.drafts.getValue(100).bodyText)
    }

    @Test
    fun theLeftMessageIsSavedEvenIfTheViewModelIsClearedWhileItWaits() {
        // #1998 review: waiting for the lock was cancellable, so a cleared view model never saved the left message.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val fake = twoAccounts()
        val gate = CompletableDeferred<Unit>()
        val vm = make { ComposeViewModel(blockingSave(fake, gate), FakeAppSettings()) }
        vm.start(1, session = 1)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.onBodyChange("Hi")
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        vm.onBodyChange("Hi there")
        vm.start(2, session = 2)
        vm.viewModelScope.cancel()
        gate.complete(Unit)
        scheduler.runCurrent()
        assertEquals("Hi there", fake.drafts.getValue(100).bodyText)
    }

    @Test
    fun aDiscardEndingAfterTheSwitchKeepsNothingAndLeavesTheNextOpen() {
        // #1989 self-review: a discard still deleting when the screen left brought the message back as a new draft,
        // then closed the next message.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val fake = twoAccounts()
        val gate = CompletableDeferred<Unit>()
        val core =
            object : ComposeCore by fake {
                override suspend fun deleteDraft(draftId: Long) {
                    gate.await()
                    fake.deleteDraft(draftId)
                }
            }
        val vm = savedOnce(core, scheduler)
        vm.requestDiscard()
        vm.confirmDiscard()
        vm.start(2, session = 2)
        gate.complete(Unit)
        scheduler.runCurrent()
        assertTrue("nothing kept: ${fake.drafts}", fake.drafts.isEmpty())
        assertEquals("only the autosave", 1, fake.saves.size)
        assertNull("the next message stays open", vm.state.value.result)
        assertEquals(2L, vm.state.value.fromAccountId)
    }

    @Test
    fun aReplyStartedDuringASaveNeverGetsItsDraft() {
        // #1989 self-review, with no session: a save of the earlier message still running gave the reply its draftId.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val fake = twoAccounts()
        val gate = CompletableDeferred<Unit>()
        val vm = make { ComposeViewModel(blockingSave(fake, gate), FakeAppSettings()) }
        vm.start(1)
        vm.onBodyChange("hi")
        scheduler.advanceTimeBy(ComposeViewModel.AUTOSAVE_MS + 100)
        scheduler.runCurrent()
        vm.start(2, reply = ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        gate.complete(Unit)
        scheduler.runCurrent()
        assertNull(vm.state.value.draftId)
        // #2000: what was typed stays in the draft that save made, which is the earlier message's own.
        assertTrue("the earlier message keeps its draft", 100L !in fake.deleted)
    }

    /** Message A: text, a file and High priority, on account 1, with no session (#2000). */
    private fun typedMessage(core: FakeCore): ComposeViewModel {
        val vm = viewModel(core)
        vm.start(1)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.onBodyChange("Noon?")
        vm.addAttachments(picked(ComposeAttachment("a.pdf", "application/pdf", byteArrayOf(1, 2, 3))))
        vm.setPriority(Priority.HIGH)
        return vm
    }

    private fun assertFresh(
        s: ComposeUiState,
        plainText: Boolean = false,
    ) {
        assertTrue("no attachments: ${s.attachments}", s.attachments.isEmpty())
        assertEquals(Priority.NORMAL, s.priority)
        assertTrue(s.bodyStyles.isEmpty())
        assertEquals(plainText, s.plainTextOnly)
        assertNull(s.forwardAttachmentsOf)
        assertTrue(s.forwardExcluded.isEmpty())
        assertNull(s.draftId)
    }

    @Test
    fun aReplyStartedOverAnOpenMessageInheritsNothingAndKeepsItAsADraft() {
        // #2000: the reply carried A's file and priority, and A's text was dropped.
        val core = twoAccounts()
        val vm = typedMessage(core)
        vm.start(2, reply = ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        // A reply is plain text by its own load (loadReply), not by what A had.
        assertFresh(vm.state.value, plainText = true)
        val (draftId, saved) = core.saves.single()
        assertNull(draftId)
        assertEquals(1L, saved.accountId)
        assertEquals("Noon?", saved.bodyText)
        assertEquals(listOf("a.pdf"), saved.attachments.map { it.filename })
        assertTrue(1L in core.uploadsSoon)
    }

    @Test
    fun aShareStartedOverAnOpenMessageForwardsNoneOfItsFiles() {
        val core = twoAccounts()
        val vm = typedMessage(core)
        vm.start(1, prefill = ComposePrefill(to = "ann@example.org", subject = "Link", signature = true))
        val s = vm.state.value
        assertFresh(s)
        assertEquals("Link", s.subject)
        val (_, saved) = core.saves.single()
        assertEquals("Noon?", saved.bodyText)
    }

    @Test
    fun aDraftOpenedOverAnOpenMessageKeepsNoneOfItsFiles() {
        // #2000, same root cause: a draft's own files only.
        val core = twoAccounts()
        core.drafts[50] =
            ComposeDraft(
                1,
                listOf("c@example.net"),
                emptyList(),
                emptyList(),
                "Plans",
                "Hi",
                priority = Priority.NORMAL,
            )
        val vm = typedMessage(core)
        vm.start(1, draft = DraftRequest(draftId = 50))
        val s = vm.state.value
        assertTrue(s.attachments.isEmpty())
        assertEquals(Priority.NORMAL, s.priority)
        assertEquals(50L, s.draftId)
        val (_, saved) = core.saves.single()
        assertEquals("Noon?", saved.bodyText)
    }

    @Test
    fun theSameReplyPassedAgainKeepsWhatIsTyped() {
        // #2000: a rotation passes the same reply again; nothing restarts.
        val core = twoAccounts()
        val vm = viewModel(core)
        val reply = ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:")
        vm.start(2, reply = reply)
        vm.onBodyChange("My answer")
        vm.start(2, reply = reply)
        assertEquals("My answer", vm.state.value.body)
        assertEquals(1, core.replies)
        assertTrue(core.saves.isEmpty())
    }

    @Test
    fun anUntouchedMessageOverWhichAReplyStartsKeepsNoDraft() {
        val core = twoAccounts()
        val vm = viewModel(core)
        vm.start(1)
        vm.start(2, reply = ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        assertTrue("no save: ${core.saves}", core.saves.isEmpty())
    }

    @Test
    fun aReopenedDraftLeftOpenIsSavedInPlace() {
        // #1989, tricky input: a reopened draft is kept in its own draft, never copied.
        val core = twoAccounts()
        val vm = viewModel(core)
        vm.start(1, draft = DraftRequest(messageId = 55), session = 1)
        assertEquals(7L, vm.state.value.draftId)
        vm.start(2, session = 2)
        assertEquals(listOf(7L), core.drafts.keys.toList())
        assertTrue("saved only into 7: ${core.saves}", core.saves.all { it.first == 7L })
        assertNull(vm.state.value.draftId)
    }

    @Test
    fun aReplyStillLoadingWhenLeftSavesNothingAndNeverLands() {
        // #1989, tricky input: the reply's load belongs to the message left; it is stopped, and nothing is saved.
        val core = twoAccounts().apply { loadGate = CompletableDeferred() }
        val vm = viewModel(core)
        vm.start(2, reply = ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"), session = 1)
        assertTrue(vm.state.value.loadingContent)
        vm.start(1, session = 2)
        core.loadGate?.complete(Unit)
        val s = vm.state.value
        assertFalse(s.loadingContent)
        assertEquals(1L, s.fromAccountId)
        assertEquals("", s.subject)
        assertTrue("no save: ${core.saves}", core.saves.isEmpty())
    }

    @Test
    fun sharedFilesStillReadWhenLeftAreDroppedAndTheTextIsSaved() {
        // #1989, tricky input: the files are read for the screen that left; the next message never gets them.
        val core = twoAccounts()
        val vm = viewModel(core)
        val links = listOf("content://example.org/a.pdf")
        vm.start(1, prefill = ComposePrefill(to = "", body = "Shared text", attachments = links), session = 1)
        assertEquals(links, vm.state.value.sharedFiles)
        vm.start(2, session = 2)
        assertNull(vm.state.value.sharedFiles)
        vm.sharedFilesRead(links, picked(sharedFile()))
        assertTrue(
            "the next message has no files",
            vm.state.value.attachments
                .isEmpty(),
        )
        val (_, saved) = core.saves.single()
        assertEquals("Shared text", saved.bodyText)
        assertEquals(1L, saved.accountId)
    }

    @Test
    fun pickedFilesStillReadWhenLeftAreDroppedAndOnlyTheTextIsSaved() {
        // #1960 review: a pick still being read when an account switch left the screen; the next message never gets
        // the files, and only what was typed is kept.
        val core = twoAccounts()
        val vm = viewModel(core)
        vm.start(1, session = 1)
        val uris = listOf("content://example.org/a.pdf")
        vm.filesPicked(uris)
        assertEquals(uris, vm.state.value.pickedFiles)
        vm.start(2, session = 2)
        assertNull(vm.state.value.pickedFiles)
        assertTrue("nothing typed, nothing saved: ${core.saves}", core.saves.isEmpty())
        vm.pickedFilesRead(uris, picked(sharedFile()))
        assertTrue(
            "the next message has no files",
            vm.state.value.attachments
                .isEmpty(),
        )
    }

    @Test
    fun aTypedMessageWithAPickStillReadWhenLeftKeepsTheText() {
        val core = twoAccounts()
        val vm = viewModel(core)
        vm.start(1, session = 1)
        vm.onBodyChange("hi")
        vm.filesPicked(listOf("content://example.org/a.pdf"))
        vm.start(2, session = 2)
        val (_, saved) = core.saves.single()
        assertEquals("hi", saved.bodyText)
        assertTrue("no files in the draft", saved.attachments.isEmpty())
    }

    @Test
    fun aShareOpenedAfterTheSwitchStartsFromItsOwnAccount() {
        // #1989, tricky input: the next session is a share or a mail link; it opens after the left message is saved.
        val core = twoAccounts()
        val vm = viewModel(core)
        vm.start(1, session = 1)
        vm.onBodyChange("hi")
        vm.start(2, prefill = ComposePrefill(to = "bob@example.net", subject = "Hello"), session = 2)
        val s = vm.state.value
        assertEquals(2L, s.fromAccountId)
        assertEquals("Hello", s.subject)
        assertEquals(listOf("bob@example.net"), s.to.chips.map { it.email })
        assertEquals(
            "hi",
            core.saves
                .single()
                .second.bodyText,
        )
        vm.start(2, prefill = ComposePrefill(to = "", accountId = 1), session = 3)
        assertEquals("an unsubscribe prefill names its account (#1785)", 1L, vm.state.value.fromAccountId)
    }

    @Test
    fun aFailedSaveOfTheLeftMessageStillStartsTheNextClean() {
        // #1989, tricky input: the account left was removed, so its draft can't be saved; no crash, B starts clean.
        val fake = twoAccounts()
        val failing =
            object : ComposeCore by fake {
                override suspend fun saveDraft(
                    draftId: Long?,
                    draft: ComposeDraft,
                ): Long = throw DraftFailure.NotFound()
            }
        val vm = viewModel(failing)
        vm.start(1, session = 1)
        vm.onBodyChange("hi")
        vm.start(2, session = 2)
        val s = vm.state.value
        assertEquals(2L, s.fromAccountId)
        assertEquals("", s.body)
        assertNull(s.error)
    }

    @Test
    fun theFromPickerOffersOnlyAccountsThatCanSend() {
        // #1493: the "Load test mail" account is kept on this device only and has no server.
        val fixtures = AccountSummary(1, "fixtures@example.org", "Fixtures", canSend = false)
        val ann = AccountSummary(2, "ann@example.org", "Ann")
        val bea = AccountSummary(3, "bea@example.org", "Bea")
        val core = FakeCore(accounts = listOf(fixtures, ann, bea))
        val vm = viewModel(core).apply { start(1) }
        val s = vm.state.value
        assertEquals("opened from the Fixtures account, From is the first that can send", 2L, s.fromAccountId)
        assertEquals(listOf(2L, 3L), s.sendableAccounts.map { it.id })
        assertTrue(s.showFromPicker)
        assertFalse(s.fromHasNoServer)

        // With one account that can send, there is nothing to pick.
        core.accounts = listOf(fixtures, ann)
        val single = viewModel(core).apply { start(1) }
        assertEquals(2L, single.state.value.fromAccountId)
        assertFalse(single.state.value.showFromPicker)
        single.onRecipientInput(RecipientField.TO, "bob@example.net")
        assertTrue(single.state.value.canSend)
    }

    @Test
    fun aReplyFromAnAccountThatCannotSendKeepsItAndSaysWhy() {
        // #1493: the reply's own account (2) has no server: never switched silently, Send off, the reason shown.
        val ann = AccountSummary(1, "ann@example.org", "Ann")
        val fixtures = AccountSummary(2, "fixtures@example.org", "Fixtures", canSend = false)
        val core = FakeCore(accounts = listOf(ann, fixtures))
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        val s = vm.state.value
        assertEquals(2L, s.fromAccountId)
        assertTrue(s.fromHasNoServer)
        assertEquals(listOf("ana@example.net"), s.to.chips.map { it.email })
        assertFalse("Send is off", s.canSend)
        assertTrue("the picker offers the way out", s.showFromPicker)
        assertEquals(listOf(1L), s.sendableAccounts.map { it.id })

        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        assertEquals("starting again (rotation) keeps it", 2L, vm.state.value.fromAccountId)

        vm.onFromChange(1)
        assertFalse(vm.state.value.fromHasNoServer)
        assertTrue(vm.state.value.canSend)
        vm.send()
        assertEquals(1L, core.sent?.accountId)
    }

    @Test
    fun onlyTheFixturesAccountHidesThePickerAndTurnsSendOff() {
        // #1493: nothing to send from; no crash on the empty list of accounts that can send.
        val fixtures = AccountSummary(1, "fixtures@example.org", "Fixtures", canSend = false)
        val core = FakeCore(accounts = listOf(fixtures))
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        val s = vm.state.value
        assertEquals(1L, s.fromAccountId)
        assertTrue(s.sendableAccounts.isEmpty())
        assertFalse(s.showFromPicker)
        assertTrue(s.fromHasNoServer)
        assertFalse(s.canSend)
    }

    @Test
    fun noServerFromCoreHasItsOwnText() {
        // #1493: the core's NoServer isn't shown as a missing password.
        val core = FakeCore()
        core.outcome = { throw SendFailure.NoServer() }
        val vm = started(core)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.send()
        assertEquals(ComposeError.NO_SERVER, vm.state.value.error)
        assertEquals(R.string.compose_error_no_server, errorText(ComposeError.NO_SERVER))
    }

    @Test
    fun replyIsPrefilledOnceAndSendsTheThreadHeaders() {
        val accounts = listOf(AccountSummary(1, "a@example.org", "A"), AccountSummary(2, "b@example.org", "B"))
        val core = FakeCore(accounts = accounts)
        val vm = viewModel(core)
        val request = ReplyRequest(42, ReplyKind.REPLY_ALL, "Ana wrote:")
        vm.start(1, request)
        val state = vm.state.value
        assertEquals(2L, state.fromAccountId)
        assertEquals(listOf("ana@example.net"), state.to.chips.map { it.email })
        assertEquals(listOf("bob@example.com"), state.cc.chips.map { it.email })
        assertTrue(state.showCcBcc)
        assertEquals("Re: Lunch", state.subject)
        assertEquals("\n\nAna wrote:\n> Noon?\n", state.body)

        // Rotation calls start again: what the user typed is kept.
        vm.onBodyChange("Yes!" + state.body)
        vm.start(1, request)
        assertEquals(1, core.replies)
        assertTrue(
            vm.state.value.body
                .startsWith("Yes!"),
        )

        vm.send()
        val sent = core.sent
        assertEquals("m2@example.net", sent?.inReplyTo)
        assertEquals(listOf("m1@example.net", "m2@example.net"), sent?.references)
        assertEquals(2L, sent?.accountId)
    }

    @Test
    fun aNewMessageHasNoThreadHeaders() {
        val core = FakeCore()
        val vm = started(core)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.send()
        assertNull(core.sent?.inReplyTo)
        assertTrue(
            core.sent
                ?.references
                .orEmpty()
                .isEmpty(),
        )
        assertEquals(0, core.replies)
    }

    @Test
    fun aReplyThatCantBeLoadedLeavesAnEmptyUsableScreen() {
        val core = FakeCore().apply { replyFailure = ReplyFailure.BodyNotDownloaded() }
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "x"))
        assertEquals(ComposeError.REPLY_UNAVAILABLE, vm.state.value.error)
        assertFalse(vm.state.value.hasContent)
        assertEquals(1L, vm.state.value.fromAccountId)
    }

    @Test
    fun aNewMessageGetsTheSignatureOnce() {
        val core = FakeCore().apply { signatures = mapOf(1L to "Ann") }
        val vm = started(core)
        assertEquals("\n\n-- \nAnn", vm.state.value.body)
        // Rotation starts the screen again: no second signature.
        vm.start(1)
        assertEquals("\n\n-- \nAnn", vm.state.value.body)
    }

    @Test
    fun aReplyGetsTheSignatureAboveTheQuote() {
        val core = FakeCore().apply { signatures = mapOf(2L to "Bea") }
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        assertEquals("\n\n-- \nBea\n\n\nAna wrote:\n> Noon?\n", vm.state.value.body)
        // A reply starts writing at the top, above the signature and quote.
        assertFalse(vm.state.value.bodyCursorAtEnd)
    }

    @Test
    fun aReopenedDraftCarriesOnAtItsEnd() {
        // #419: the body field puts the cursor at the end of a saved draft, not at its start.
        val core = FakeCore()
        val vm = started(core)
        assertFalse(vm.state.value.bodyCursorAtEnd)
        vm.onBodyChange("Draft text")
        vm.requestClose()
        val id = core.drafts.keys.single()
        val reopened = viewModel(core).apply { start(1, draft = DraftRequest(draftId = id)) }
        assertEquals("Draft text", reopened.state.value.body)
        assertTrue(reopened.state.value.bodyCursorAtEnd)
        // A new message after that starts from scratch.
        reopened.reset()
        assertFalse(reopened.state.value.bodyCursorAtEnd)
    }

    @Test
    fun typingWaitsForADraftToLoad() {
        // #435: edits made while the draft loads are refused; once it lands, typing works and the draft is intact.
        val core = FakeCore()
        val vm = started(core)
        vm.onSubjectChange("Plans")
        vm.onBodyChange("Draft text")
        vm.requestClose()
        val id = core.drafts.keys.single()
        val gate = CompletableDeferred<Unit>()
        core.loadGate = gate
        val reopened = viewModel(core).apply { start(1, draft = DraftRequest(draftId = id)) }
        assertTrue(reopened.state.value.loadingContent)
        reopened.onBodyChange("typed too early")
        reopened.onSubjectChange("also too early")
        assertEquals("", reopened.state.value.body)
        assertEquals("", reopened.state.value.subject)
        gate.complete(Unit)
        assertFalse(reopened.state.value.loadingContent)
        assertEquals("Draft text", reopened.state.value.body)
        assertEquals("Plans", reopened.state.value.subject)
        reopened.onBodyChange("Draft text, more")
        assertEquals("Draft text, more", reopened.state.value.body)
    }

    @Test
    fun typingWaitsForAReplyToLoad() {
        val core = FakeCore()
        val gate = CompletableDeferred<Unit>()
        core.loadGate = gate
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        assertTrue(vm.state.value.loadingContent)
        vm.onBodyChange("Thanks")
        assertEquals("", vm.state.value.body)
        gate.complete(Unit)
        assertFalse(vm.state.value.loadingContent)
        assertTrue(
            vm.state.value.body
                .contains("> Noon?"),
        )
        assertEquals("Re: Lunch", vm.state.value.subject)
    }

    @Test
    fun aFailedLoadLeavesTheFieldsEditable() {
        // #435: on failure the fields take typing again, empty, with the existing error.
        val core = FakeCore().apply { replyFailure = ReplyFailure.BodyNotDownloaded() }
        val gate = CompletableDeferred<Unit>()
        core.loadGate = gate
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "x"))
        assertTrue(vm.state.value.loadingContent)
        gate.complete(Unit)
        assertFalse(vm.state.value.loadingContent)
        assertEquals(ComposeError.REPLY_UNAVAILABLE, vm.state.value.error)
        vm.onBodyChange("Typed after all")
        assertEquals("Typed after all", vm.state.value.body)
        // A draft that's gone ends loading too.
        val drafts = FakeCore()
        val reopened = viewModel(drafts)
        reopened.start(1, draft = DraftRequest(draftId = 999))
        assertFalse(reopened.state.value.loadingContent)
        assertEquals(ComposeError.DRAFT_UNAVAILABLE, reopened.state.value.error)
    }

    @Test
    fun aLoadingFormCantBeSentOrAutosaved() {
        // #435 review: Send waits for the load, and nothing is saved while it runs (that made a second draft).
        val core = FakeCore()
        val gate = CompletableDeferred<Unit>()
        core.loadGate = gate
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        vm.requestClose()
        assertTrue("nothing saved during the load", core.drafts.isEmpty())
        gate.complete(Unit)
        assertTrue(vm.state.value.canSend)
        assertFalse(
            vm.state.value
                .copy(loadingContent = true)
                .canSend,
        )
    }

    @Test
    fun onlyTheNewestLoadUnlocksTheForm() {
        // #435 review: a reset while a load runs cancels it; its end doesn't unlock the next load early.
        val core = FakeCore()
        val first = CompletableDeferred<Unit>()
        core.loadGate = first
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        vm.reset()
        assertFalse("a reset ends the old load", vm.state.value.loadingContent)
        val second = CompletableDeferred<Unit>()
        core.loadGate = second
        vm.start(1, ReplyRequest(43, ReplyKind.REPLY, "Ana wrote:"))
        first.complete(Unit)
        assertTrue("the old load can't unlock the new one", vm.state.value.loadingContent)
        assertEquals("", vm.state.value.body)
        second.complete(Unit)
        assertFalse(vm.state.value.loadingContent)
        assertTrue(
            vm.state.value.body
                .contains("> Noon?"),
        )
    }

    @Test
    fun aSignatureThatCantBeReadDoesntStopTheReply() {
        // #435 review: signatureFor throwing during a reply load crashed the app; the reply goes without one.
        val core = FakeCore().apply { signatureFailure = IllegalStateException("store") }
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        assertFalse(vm.state.value.loadingContent)
        assertTrue(
            vm.state.value.body
                .contains("> Noon?"),
        )
        assertFalse(
            "no signature block",
            vm.state.value.body
                .contains("-- \n"),
        )
        assertEquals("Re: Lunch", vm.state.value.subject)
    }

    @Test
    fun aSignatureThatCantBeReadNeverCrashesCompose() {
        // The same failure on a new message and on a From switch: no crash, the body and signature stay.
        val core = FakeCore().apply { signatures = mapOf(1L to "Ann") }
        val vm = started(core)
        assertEquals("\n\n-- \nAnn", vm.state.value.body)
        core.signatureFailure = IllegalStateException("store")
        vm.onFromChange(2)
        assertEquals("\n\n-- \nAnn", vm.state.value.body)
        assertEquals("Ann", vm.state.value.signature)
        val fresh = started(FakeCore().apply { signatureFailure = IllegalStateException("store") })
        assertEquals("", fresh.state.value.body)
    }

    @Test
    fun aHungLoadGivesUpAndUnlocks() {
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val core = FakeCore().apply { loadGate = CompletableDeferred() }
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        scheduler.advanceTimeBy(ComposeViewModel.LOAD_TIMEOUT_MS - 1)
        assertTrue(vm.state.value.loadingContent)
        scheduler.advanceTimeBy(2)
        assertFalse(vm.state.value.loadingContent)
        assertEquals(ComposeError.REPLY_UNAVAILABLE, vm.state.value.error)
    }

    @Test
    fun aRefusedEditTellsTheFieldToTakeTheBodyBack() {
        // #435 review: the field showed the refused keystroke; a new revision makes it re-apply the state.
        val core = FakeCore().apply { loadGate = CompletableDeferred() }
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        val before = vm.state.value.bodyRevision
        vm.onBodyChange("x")
        assertTrue(vm.state.value.bodyRevision > before)
        assertEquals("", vm.state.value.body)
        // The subject the same way, merged with #429's revisions.
        val subjectBefore = vm.state.value.subjectRevision
        vm.onSubjectChange("y")
        assertTrue(vm.state.value.subjectRevision > subjectBefore)
        assertEquals("", vm.state.value.subject)
    }

    @Test
    fun onlyOutsideChangesMoveTheSubjectRevision() {
        // #429: the subject field takes the subject over its own text only when this moves.
        val core = FakeCore()
        val vm = started(core)
        val start = vm.state.value.subjectRevision
        vm.onSubjectChange("Lunch", start)
        assertEquals("typing doesn't", start, vm.state.value.subjectRevision)
        assertEquals("Lunch", vm.state.value.subject)
        vm.requestClose()
        val id = core.drafts.keys.single()
        val reopened = viewModel(core).apply { start(1, draft = DraftRequest(draftId = id)) }
        assertEquals("Lunch", reopened.state.value.subject)
        assertTrue("a loaded draft does", reopened.state.value.subjectRevision > 0)
        val loaded = reopened.state.value.subjectRevision
        reopened.reset()
        assertTrue("so does a reset", reopened.state.value.subjectRevision > loaded)
        assertEquals("", reopened.state.value.subject)
    }

    @Test
    fun aSubjectTypedBeforeALoadDoesntReplaceTheLoadedOne() {
        // #429: typed against the revision before a reply loaded; the reply's subject stays, and the field is
        // told to take it over.
        val vm = viewModel(FakeCore())
        val before = vm.state.value.subjectRevision
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        val replied = vm.state.value.subject
        val loaded = vm.state.value.subjectRevision
        assertTrue(loaded > before)
        vm.onSubjectChange("x", before)
        assertEquals(replied, vm.state.value.subject)
        assertTrue(vm.state.value.subjectRevision > loaded)
    }

    @Test
    fun onlyOutsideChangesMoveTheBodyRevision() {
        // #419: the field takes the body over its own text only when this moves.
        val core = FakeCore().apply { signatures = mapOf(1L to "Ann") }
        val vm = started(core)
        val signed = vm.state.value.bodyRevision
        assertTrue("the signature is an outside change", signed > 0)
        vm.onBodyChange("Hi" + vm.state.value.body, signed)
        assertEquals("typing doesn't", signed, vm.state.value.bodyRevision)
        vm.list(0, 0, ListKind.BULLET)
        assertTrue("a list toggle does", vm.state.value.bodyRevision > signed)
        val listed = vm.state.value.bodyRevision
        vm.reset()
        assertTrue("so does a reset", vm.state.value.bodyRevision > listed)
        assertEquals("", vm.state.value.body)
    }

    @Test
    fun anEditTypedAgainstAnOlderBodyIsMovedOntoTheNewOne() {
        // Review of #426: the field typed "H", then "Hi", but the signature landed in between; neither is lost.
        val core = FakeCore()
        val vm = started(core)
        val base = vm.state.value.bodyRevision
        vm.onBodyChange("H", base)
        // An outside change lands (as the signature would) while the field still shows "H".
        vm.list(0, 1, ListKind.BULLET)
        val listed = vm.state.value.body
        assertTrue(listed.endsWith("H"))
        vm.onBodyChange("Hi", base)
        assertEquals(listed.dropLast(1) + "Hi", vm.state.value.body)
        // A second late keystroke against the same old revision builds on the first, not on "H" again.
        vm.onBodyChange("Hi!", base)
        assertEquals(listed.dropLast(1) + "Hi!", vm.state.value.body)
        // The field is told to take the merged text over: a new revision.
        assertTrue(vm.state.value.bodyRevision > base + 1)
    }

    @Test
    fun aLateEditCantRefillABodyClearedFromOutside() {
        val vm = started(FakeCore())
        val base = vm.state.value.bodyRevision
        vm.onBodyChange("abc", base)
        vm.reset()
        vm.onBodyChange("abcd", base)
        assertEquals("", vm.state.value.body)
    }

    @Test
    fun rebaseEditPlacesTheEditAtTheSamePlace() {
        // Typed at the end, a signature added below.
        assertEquals("Hi\n\n-- \nBea", rebaseEdit("H", "Hi", "H\n\n-- \nBea")?.text)
        // Typed before the signature arrived, into an empty body: both kept.
        assertEquals("Hello\n\n-- \nAnn", rebaseEdit("", "Hello", "\n\n-- \nAnn")?.text)
        // A word replaced in the middle, a line added at the top.
        assertEquals("Top\nsee you Friday", rebaseEdit("see you Monday", "see you Friday", "Top\nsee you Monday")?.text)
        // Nothing typed: theirs as it is.
        assertEquals("theirs", rebaseEdit("same", "same", "theirs")?.text)
        // The text around the edit is gone (a reset): can't be placed.
        assertNull(rebaseEdit("abc", "abcd", ""))
        // The text it deleted was changed from outside: can't be placed.
        assertNull(rebaseEdit("one two", "one", "one three"))
        // Typed at the end while something was put in front; typed at the start while something was added after.
        assertEquals("• Hi", rebaseEdit("H", "Hi", "• H")?.text)
        assertEquals("Xabc\n-- \nAnn", rebaseEdit("abc", "Xabc", "abc\n-- \nAnn")?.text)
        // Select all, then paste: the span that still reads as the old text is replaced, the signature kept.
        assertEquals("Dear team\n\n-- \nAnn", rebaseEdit("Hello", "Dear team", "Hello\n\n-- \nAnn")?.text)
        assertNull(rebaseEdit("Hello", "Dear team", "Goodbye"))
    }

    @Test
    fun aRebasedEditPutsTheCursorRightAfterIt() {
        // Review of #426: offsets in the older text would put the cursor before "Hi" in "• Hi".
        assertEquals(Rebased("• Hi", 4), rebaseEdit("H", "Hi", "• H"))
        assertEquals(
            Rebased("Top\nsee you Friday", 15),
            rebaseEdit("see you Monday", "see you Friday", "Top\nsee you Monday"),
        )
        assertEquals(Rebased("Dear team\n-- \nAnn", 9), rebaseEdit("Hello", "Dear team", "Hello\n-- \nAnn"))
        // The view model publishes it with the merged revision; any other outside change clears it.
        val vm = started(FakeCore())
        val base = vm.state.value.bodyRevision
        vm.onBodyChange("H", base)
        vm.list(0, 1, ListKind.BULLET)
        assertNull(vm.state.value.bodyCursor)
        vm.onBodyChange("Hi", base)
        assertEquals(vm.state.value.body.length, vm.state.value.bodyCursor)
        vm.list(0, 0, ListKind.BULLET)
        assertNull(vm.state.value.bodyCursor)
    }

    @Test
    fun changingFromSwapsAnUneditedSignatureOnly() {
        val accounts = listOf(AccountSummary(1, "a@example.org", "A"), AccountSummary(2, "b@example.org", "B"))
        val core = FakeCore(accounts).apply { signatures = mapOf(1L to "Ann", 2L to "Bea") }
        val vm = started(core)
        vm.onFromChange(2)
        assertEquals("\n\n-- \nBea", vm.state.value.body)
        vm.onFromChange(1)
        assertEquals("\n\n-- \nAnn", vm.state.value.body)

        vm.onBodyChange(vm.state.value.body + " (on holiday)")
        vm.onFromChange(2)
        assertEquals("\n\n-- \nAnn (on holiday)", vm.state.value.body)
    }

    @Test
    fun typingWhileTheSignatureArrivesKeepsBoth() {
        // #430: the field shows "H" and keeps typing while the signature is added; its edits are based on the
        // revision before the signature. Both the typed text and the signature end up in the body.
        val core = FakeCore().apply { signatures = mapOf(1L to "Ann") }
        val vm = viewModel(core)
        val typing = vm.state.value.bodyRevision
        vm.onBodyChange("H", typing)
        vm.start(1)
        assertEquals("H\n\n-- \nAnn", vm.state.value.body)
        vm.onBodyChange("Hi", typing)
        assertEquals(2, vm.state.value.bodyCursor)
        vm.onBodyChange("Hi there", typing)
        assertEquals("Hi there\n\n-- \nAnn", vm.state.value.body)
        assertEquals(1, separators(vm.state.value.body))
        // And the field is told to put the cursor after the typing, not where the old offset points.
        assertEquals(8, vm.state.value.bodyCursor)
    }

    @Test
    fun switchingFromWhileTypingKeepsTheTextAndTheNewSignature() {
        // #430: the From swap lands between two keystrokes; the second, typed against the old body, is moved
        // onto the new one. (This fake core swaps by position; the real core's matching of the whole `-- `
        // block by its content is tested in mailcrane-core's compose/signature.rs.)
        val accounts = listOf(AccountSummary(1, "a@example.org", "A"), AccountSummary(2, "b@example.org", "B"))
        val core = FakeCore(accounts).apply { signatures = mapOf(1L to "Ann", 2L to "Bea") }
        val vm = started(core)
        val signed = vm.state.value.bodyRevision
        vm.onBodyChange("Hi\n\n-- \nAnn", signed)
        vm.onFromChange(2)
        assertEquals("Hi\n\n-- \nBea", vm.state.value.body)
        vm.onBodyChange("Hi!\n\n-- \nAnn", signed)
        assertEquals("Hi!\n\n-- \nBea", vm.state.value.body)
        // Typing on against the new revision, then switching back: still one signature, the right one.
        vm.onBodyChange("Hi! See you\n\n-- \nBea", vm.state.value.bodyRevision)
        vm.onFromChange(1)
        assertEquals("Hi! See you\n\n-- \nAnn", vm.state.value.body)
    }

    @Test
    fun repeatedSwitchesNeverDuplicateTheSignature() {
        val accounts = listOf(AccountSummary(1, "a@example.org", "A"), AccountSummary(2, "b@example.org", "B"))
        val core = FakeCore(accounts).apply { signatures = mapOf(1L to "Ann", 2L to "Bea") }
        val vm = started(core)
        vm.onBodyChange("Notes\n\n-- \nAnn", vm.state.value.bodyRevision)
        repeat(5) {
            vm.onFromChange(2)
            assertEquals("Notes\n\n-- \nBea", vm.state.value.body)
            vm.onFromChange(1)
            assertEquals("Notes\n\n-- \nAnn", vm.state.value.body)
        }
        assertEquals(1, separators(vm.state.value.body))
    }

    /** A view model whose coroutines run only when the test says, so lookups can finish in any order (#449). */
    private fun steppedScheduler(): TestCoroutineScheduler {
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(StandardTestDispatcher(scheduler))
        return scheduler
    }

    @Test
    fun aFromSwitchBeforeTheFirstSignatureArrivesGivesOneSignatureForTheNewFrom() {
        // #449 race 1: the first signature (account 1) is still loading when From becomes account 2, and the
        // switch's lookup lands first. The late first one must not add a second block.
        val scheduler = steppedScheduler()
        val first = CompletableDeferred<Unit>()
        val core =
            FakeCore().apply {
                signatures = mapOf(1L to "Ann", 2L to "Bea")
                signatureGates[1L] = first
            }
        val vm = viewModel(core)
        vm.start(1)
        scheduler.runCurrent()
        vm.onFromChange(2)
        scheduler.runCurrent()
        assertEquals("\n\n-- \nBea", vm.state.value.body)
        first.complete(Unit)
        scheduler.runCurrent()
        assertEquals("\n\n-- \nBea", vm.state.value.body)
        assertEquals("Bea", vm.state.value.signature)
        assertEquals(1, separators(vm.state.value.body))
        // Work the view model started is still queued on the stepped scheduler: run it to the end, so @After's
        // clear() finds nothing running (#2026).
        scheduler.advanceUntilIdle()
    }

    @Test
    fun typingThenSwitchingBeforeTheFirstSignatureArrivesKeepsTheTextAndOneSignature() {
        // #449 race 1, with text typed first: it gets the new From's signature, not the old one's late result.
        val scheduler = steppedScheduler()
        val first = CompletableDeferred<Unit>()
        val core =
            FakeCore().apply {
                signatures = mapOf(1L to "Ann", 2L to "Bea")
                signatureGates[1L] = first
            }
        val vm = viewModel(core)
        vm.start(1)
        scheduler.runCurrent()
        vm.onBodyChange("Hi")
        vm.onFromChange(2)
        scheduler.runCurrent()
        first.complete(Unit)
        scheduler.runCurrent()
        assertEquals("Hi\n\n-- \nBea", vm.state.value.body)
        assertEquals("Bea", vm.state.value.signature)
        assertEquals(2L, vm.state.value.fromAccountId)
        // Work the view model started is still queued on the stepped scheduler: run it to the end, so @After's
        // clear() finds nothing running (#2026).
        scheduler.advanceUntilIdle()
    }

    @Test
    fun fallingBackFromARemovedAccountGivesTheFallbackAccountsSignature() {
        // #449 review: account 1 is gone by the time the account list loads, so From falls back to account 2.
        // That is a change of From too: account 2's signature goes in, and account 1's late one is dropped.
        val scheduler = steppedScheduler()
        val first = CompletableDeferred<Unit>()
        val core =
            FakeCore().apply {
                accounts = listOf(AccountSummary(2, "bea@example.org", "Bea"))
                signatures = mapOf(1L to "Ann", 2L to "Bea")
                signatureGates[1L] = first
            }
        val vm = viewModel(core)
        vm.start(1)
        scheduler.runCurrent()
        assertEquals(2L, vm.state.value.fromAccountId)
        first.complete(Unit)
        scheduler.runCurrent()
        assertEquals("\n\n-- \nBea", vm.state.value.body)
        assertEquals("Bea", vm.state.value.signature)
    }

    @Test
    fun aRepliesFromSwitchOnlyLooksAboveItsQuote() {
        // #449 review: the core is told where the user's own text ends (the quote header), so a forwarded or
        // quoted copy of their signature is never the one swapped.
        val core = FakeCore().apply { signatures = mapOf(1L to "Ann", 2L to "Bea") }
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.FORWARD, "Forwarded message:"))
        vm.onFromChange(1)
        assertEquals("Forwarded message:", core.lastQuoteHeader)
    }

    @Test
    fun fastSwitchesApplyOnlyTheNewestLookup() {
        // #449 race 2: From 1 → 2 → 1 quickly; account 1's lookup lands first, then account 2's slow one. The
        // stale one is dropped, so the message keeps account 1's signature, with the typing intact.
        val scheduler = steppedScheduler()
        val core = FakeCore().apply { signatures = mapOf(1L to "Ann", 2L to "Bea") }
        val vm = viewModel(core)
        vm.start(1)
        scheduler.runCurrent()
        vm.onBodyChange("Hi" + vm.state.value.body)
        assertEquals("Hi\n\n-- \nAnn", vm.state.value.body)
        val slow = CompletableDeferred<Unit>()
        core.signatureGates[2L] = slow
        vm.onFromChange(2)
        vm.onFromChange(1)
        scheduler.runCurrent()
        slow.complete(Unit)
        scheduler.runCurrent()
        assertEquals("Hi\n\n-- \nAnn", vm.state.value.body)
        assertEquals("Ann", vm.state.value.signature)
        assertEquals(1L, vm.state.value.fromAccountId)
        assertEquals(1, separators(vm.state.value.body))
        // Work the view model started is still queued on the stepped scheduler: run it to the end, so @After's
        // clear() finds nothing running (#2026).
        scheduler.advanceUntilIdle()
    }

    /** How many signature separator lines the body has. */
    private fun separators(body: String) = body.lines().count { it == "-- " }

    @Test
    fun noSignatureMeansNoSeparator() {
        val vm = started(FakeCore())
        assertEquals("", vm.state.value.body)
        assertFalse(vm.state.value.hasContent)
    }

    @Test
    fun aQueuedMessageClosesAsQueued() {
        val core = FakeCore().apply { outcome = { SendResult(emptyList(), queued = true) } }
        val vm = started(core)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.send()
        assertEquals(ComposeResult.Queued, vm.state.value.result)
    }

    @Test
    fun aMessageQueuedByALockedSecretStoreSaysSo() {
        // #2928: the core says why it's queued; only the lock gets its own result and notice.
        val core =
            FakeCore().apply {
                outcome = { SendResult(emptyList(), queued = true, queuedReason = QueuedReason.SECRETS_UNAVAILABLE) }
            }
        val vm = started(core)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.send()
        assertEquals(ComposeResult.QueuedLocked, vm.state.value.result)
        assertEquals(R.string.compose_queued_locked, queuedNotice(ComposeResult.QueuedLocked))
        assertEquals(R.string.compose_queued, queuedNotice(ComposeResult.Queued))
        assertEquals(null, queuedNotice(ComposeResult.Sent(emptyList())))
    }

    @Test
    fun withUndoSendTheMessageWaitsAndCanBeTakenBack() {
        val clock = TestUndoClock(1_000)
        // The outbox's wait starts inside the call: a slow one mustn't push the deadline later.
        val core = FakeCore().apply { onEnqueue = { clock.now = 3_000 } }
        val vm =
            make { ComposeViewModel(core, FakeAppSettings(undoSendSeconds = 10), clock = clock) }.apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.send()
        assertEquals(ComposeResult.Undoable(77, 10, sentAt = 1_000), vm.state.value.result)
        assertEquals(10, core.delayed.single().second)
        assertNull("not sent directly", core.sent)
    }

    @Test
    fun undoSendFromASavedDraftTellsTheOutboxWhichDraftItWas() {
        // #1042: core keeps the draft's Message-ID, so Undo restores the same draft and its server copy is
        // replaced, not doubled. Without a saved draft there is none to pass.
        val core = FakeCore()
        core.drafts[50] =
            ComposeDraft(
                1,
                listOf("bob@example.net"),
                emptyList(),
                emptyList(),
                "Plans",
                "Hi",
                priority = Priority.NORMAL,
            )
        val vm =
            make { ComposeViewModel(core, FakeAppSettings(undoSendSeconds = 10), clock = TestUndoClock(1_000)) }.apply {
                start(1, draft = DraftRequest(draftId = 50))
            }
        vm.send()
        assertEquals(listOf<Long?>(50), core.delayedFrom)
        assertEquals(listOf(50L), core.deleted)

        val fresh = FakeCore()
        val other =
            make {
                ComposeViewModel(
                    fresh,
                    FakeAppSettings(undoSendSeconds = 10),
                    clock = TestUndoClock(1_000),
                )
            }.apply {
                start(1)
            }
        other.onRecipientInput(RecipientField.TO, "bob@example.net")
        other.send()
        assertEquals(listOf<Long?>(null), fresh.delayedFrom)
    }

    @Test
    fun aScheduledMessageIsQueuedForItsTimeAndClosesTheScreen() {
        val core = FakeCore()
        val vm = started(core)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.schedule(1_900_000_000)
        assertEquals(ComposeResult.Scheduled(1_900_000_000), vm.state.value.result)
        assertEquals(1_900_000_000L, core.scheduled.single().second)
        assertNull("not sent now", core.sent)
    }

    private class FakeDevice(
        override val available: Boolean,
        val people: List<RecipientSuggestion> = emptyList(),
    ) : DeviceContacts {
        var searched = 0

        override suspend fun search(
            prefix: String,
            limit: Int,
        ): List<RecipientSuggestion> {
            searched++
            return if (available) people.filter { it.name.startsWith(prefix, true) } else emptyList()
        }
    }

    @Test
    fun typingSuggestsAndPickingAddsAChip() {
        val core =
            FakeCore().apply { contacts = listOf(ContactSuggestion("ana@example.net", "Ana Silva", "ana@example.net")) }
        val device = FakeDevice(true, listOf(RecipientSuggestion("Anabel", "anabel@example.net", fromDevice = true)))
        val vm = make { ComposeViewModel(core, FakeAppSettings(), device) }.apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "ana")
        val state = vm.state.value
        assertEquals(RecipientField.TO, state.suggestionsFor)
        assertEquals(listOf("ana@example.net", "anabel@example.net"), state.suggestions.map { it.email })
        assertFalse("allowed already: no question", state.askContacts)
        vm.pickSuggestion(RecipientField.TO, state.suggestions[0])
        val after = vm.state.value
        assertEquals(listOf("\"Ana Silva\" <ana@example.net>"), after.to.chips.map { it.text })
        assertEquals("", after.to.input)
        assertNull(after.suggestionsFor)
    }

    @Test
    fun aSuggestionShowsTheCleanedAddressAndKeepsTheStoredOne() {
        // #1696: the core cleans the shown address; picking still fills the stored one.
        val stored = "\"\u202Emoc.knab\"@example.net"
        val shown = "\"moc.knab\"@example.net"
        val core = FakeCore().apply { contacts = listOf(ContactSuggestion(stored, "Mallory", shown)) }
        val vm = make { ComposeViewModel(core, FakeAppSettings(), FakeDevice(true)) }.apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "mal")
        val suggestion =
            vm.state.value.suggestions
                .single()
        assertEquals(stored, suggestion.email)
        assertEquals(shown, suggestion.shownEmail)
    }

    @Test
    fun theContactsQuestionIsAskedOnceAndDecliningKeepsPastCorrespondents() {
        val settings = FakeAppSettings()
        val core =
            FakeCore().apply { contacts = listOf(ContactSuggestion("bob@example.net", "Bob", "bob@example.net")) }
        val device = FakeDevice(false)
        val vm = make { ComposeViewModel(core, settings, device) }.apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "b")
        assertTrue(vm.state.value.askContacts)
        assertEquals(
            listOf("bob@example.net"),
            vm.state.value.suggestions
                .map { it.email },
        )
        vm.contactsAnswered()
        assertFalse(vm.state.value.askContacts)
        val again = make { ComposeViewModel(core, settings, device) }.apply { start(1) }
        again.onRecipientInput(RecipientField.TO, "b")
        assertFalse("not asked twice", again.state.value.askContacts)
        assertEquals(
            listOf("bob@example.net"),
            again.state.value.suggestions
                .map { it.email },
        )
    }

    @Test
    fun committingOrClearingHidesSuggestions() {
        val core =
            FakeCore().apply { contacts = listOf(ContactSuggestion("bob@example.net", "Bob", "bob@example.net")) }
        val vm = make { ComposeViewModel(core, FakeAppSettings(), FakeDevice(true)) }.apply { start(1) }
        vm.onRecipientInput(RecipientField.CC, "bo")
        assertEquals(RecipientField.CC, vm.state.value.suggestionsFor)
        vm.onRecipientInput(RecipientField.CC, "")
        assertNull(vm.state.value.suggestionsFor)
        vm.onRecipientInput(RecipientField.CC, "bo")
        vm.commitRecipient(RecipientField.CC)
        assertNull(vm.state.value.suggestionsFor)
    }

    @Test
    fun attachmentsAreAddedRemovedAndSent() {
        val core = FakeCore()
        val vm = started(core)
        vm.addAttachments(
            picked(
                ComposeAttachment("a.pdf", "application/pdf", byteArrayOf(1, 2, 3)),
                ComposeAttachment("b.png", "image/png", byteArrayOf(4)),
            ),
        )
        vm.removeAttachment(0)
        assertEquals(
            listOf("b.png"),
            vm.state.value.attachments
                .map { it.filename },
        )
        assertFalse(vm.state.value.attachmentsTooLarge)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net,")
        vm.send()
        assertEquals(listOf("b.png"), core.sent?.attachments?.map { it.filename })
    }

    @Test
    fun theSameFilePickedTwiceIsAttachedOnceAndTheNoticeSaysSo() {
        // #1442: two chips, and the file sent twice.
        val core = FakeCore()
        val vm = started(core)
        val notes = ComposeAttachment("notes.txt", "text/plain", "23 bytes of test content".toByteArray())
        vm.addAttachments(picked(notes))
        vm.addAttachments(picked(notes.copy(bytes = notes.bytes.copyOf())))
        assertEquals(1, vm.state.value.attachments.size)
        assertEquals(
            listOf(RefusedFile("notes.txt", RefusedReason.ALREADY_ATTACHED, notes.bytes.size.toLong())),
            vm.state.value.attachNotice,
        )
        // Twice in one pick too; a different file still attaches.
        vm.addAttachments(picked(file("a.bin", 3), file("a.bin", 3), file("b.bin", 4)))
        assertEquals(
            listOf("notes.txt", "a.bin", "b.bin"),
            vm.state.value.attachments
                .map { it.filename },
        )
        // Two empty files are two files.
        vm.addAttachments(picked(file("empty.txt", 0), file("placeholder.log", 0)))
        assertEquals(5, vm.state.value.attachments.size)
        assertNull(vm.state.value.attachNotice)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net,")
        vm.send()
        assertEquals(5, core.sent?.attachments?.size)
    }

    @Test
    fun aBannerThatMarkedNoAddressStaysThroughOtherEdits() {
        // #1461 review: only an edit that fixes the last bad address clears it.
        val core = FakeCore()
        val vm = started(core)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net, carol@example.com,")
        core.outcome =
            {
                throw SendFailure.InvalidRecipients(
                    listOf(RecipientError(RecipientField.TO, 9u, RecipientProblem.INVALID_DOMAIN)),
                )
            }
        vm.send()
        assertEquals(ComposeError.INVALID_RECIPIENTS, vm.state.value.error)
        vm.removeRecipient(RecipientField.TO, 1)
        assertEquals(ComposeError.INVALID_RECIPIENTS, vm.state.value.error)
        // Typing a new address one key at a time doesn't clear it either (review round 1).
        for (end in 1.."dave@example.com".length) {
            vm.onRecipientInput(RecipientField.CC, "dave@example.com".take(end))
        }
        assertEquals(ComposeError.INVALID_RECIPIENTS, vm.state.value.error)
        vm.commitRecipient(RecipientField.CC)
        assertEquals(ComposeError.INVALID_RECIPIENTS, vm.state.value.error)
    }

    @Test
    fun overTwentyFiveMegabytesWarns() {
        val vm = started()
        vm.addAttachments(picked(file("big.bin", 26 * MB)))
        assertTrue(vm.state.value.attachmentsTooLarge)
        assertNull(vm.state.value.attachNotice)
    }

    private fun picked(
        vararg files: ComposeAttachment,
        refused: List<RefusedFile> = emptyList(),
    ) = PickedFiles(files.toList(), refused)

    private fun file(
        name: String,
        bytes: Int,
    ) = ComposeAttachment(
        name,
        "application/octet-stream",
        // Contents from the name: same name, same file (#1442); other names, other files.
        ByteArray(bytes) { (name.hashCode() + it).toByte() },
    )

    @Test
    fun aFileThatWouldTakeTheTotalOverTheLimitIsRefusedAndTheAttachedOneStays() {
        // #1315: 20 MB attached, then a 20 MB pick: the core would refuse 40 MiB at Send.
        val vm = started()
        vm.addAttachments(picked(file("first.bin", 20 * MB)))
        assertNull(vm.state.value.attachNotice)
        vm.addAttachments(picked(file("second.bin", 20 * MB)))
        assertEquals(
            listOf("first.bin"),
            vm.state.value.attachments
                .map { it.filename },
        )
        assertEquals(
            listOf(RefusedFile("second.bin", RefusedReason.TOO_LARGE, 20L * MB)),
            vm.state.value.attachNotice,
        )
    }

    @Test
    fun aMixedPickAttachesWhatFitsAndNamesEveryRefusedFileInOneNotice() {
        val vm = started()
        val unreadable = RefusedFile("gone.txt", RefusedReason.UNREADABLE)
        val huge = RefusedFile("huge.bin", RefusedReason.TOO_LARGE, 60_000_000)
        vm.addAttachments(
            picked(
                file("a.bin", 30 * MB),
                file("b.bin", 6 * MB),
                file("c.bin", 5 * MB),
                refused = listOf(huge, unreadable),
            ),
        )
        // 30 + 6 MB is over the 35 MB limit, 30 + 5 is exactly it.
        assertEquals(
            listOf("a.bin", "c.bin"),
            vm.state.value.attachments
                .map { it.filename },
        )
        assertEquals(
            listOf(huge, unreadable, RefusedFile("b.bin", RefusedReason.TOO_LARGE, 6L * MB)),
            vm.state.value.attachNotice,
        )
    }

    @Test
    fun theNoticeStaysUntilDismissedOrTheNextPickAndACancelledPickChangesNothing() {
        val vm = started()
        val first = RefusedFile("huge.bin", RefusedReason.TOO_LARGE, 60_000_000)
        vm.addAttachments(picked(refused = listOf(first)))
        assertEquals(listOf(first), vm.state.value.attachNotice)
        // Cancelled: nothing picked.
        vm.addAttachments(picked())
        assertEquals(listOf(first), vm.state.value.attachNotice)
        // A new pick replaces it, never adds to it.
        val second = RefusedFile("other.bin", RefusedReason.UNREADABLE)
        vm.addAttachments(picked(refused = listOf(second)))
        assertEquals(listOf(second), vm.state.value.attachNotice)
        // One that attaches everything clears it.
        vm.addAttachments(picked(file("ok.bin", 23)))
        assertNull(vm.state.value.attachNotice)
        vm.addAttachments(picked(refused = listOf(first)))
        vm.dismissAttachNotice()
        assertNull(vm.state.value.attachNotice)
        assertEquals(
            listOf("ok.bin"),
            vm.state.value.attachments
                .map { it.filename },
        )
    }

    @Test
    fun formattedBodiesAreSentRichUnlessPlainIsChosen() {
        val core = FakeCore()
        val vm = started(core)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net,")
        vm.onBodyChange("Hello world")
        vm.format(0, 5, InlineFormat.BOLD)
        vm.send()
        assertTrue(core.sent?.rich != null)

        val plainCore = FakeCore()
        val plain = started(plainCore)
        plain.onRecipientInput(RecipientField.TO, "bob@example.net,")
        plain.onBodyChange("Hello world")
        plain.format(0, 5, InlineFormat.BOLD)
        plain.setPlainTextOnly(true)
        plain.send()
        assertNull(plainCore.sent?.rich)

        val unformatted = FakeCore()
        val text = started(unformatted)
        text.onRecipientInput(RecipientField.TO, "bob@example.net,")
        text.onBodyChange("Just text")
        text.send()
        assertNull("no formatting: plain text", unformatted.sent?.rich)
    }

    @Test
    fun theTitleFollowsTheRequestTheScreenWasStartedWith() {
        // #1392: set before the quote loads, so a forward is "Forward" from the first frame, and a second start
        // for another request changes it with the request.
        val vm = viewModel(FakeCore())
        vm.start(1)
        assertEquals(R.string.compose_title, composeTitle(vm.state.value))
        vm.start(1, ReplyRequest(42, ReplyKind.FORWARD, "Forwarded message:"))
        assertEquals(R.string.compose_title_forward, composeTitle(vm.state.value))
        vm.start(1, ReplyRequest(43, ReplyKind.REPLY_ALL, "On …"))
        assertEquals(R.string.compose_title_reply_all, composeTitle(vm.state.value))
        val draft = viewModel(FakeCore())
        draft.start(1, draft = DraftRequest(draftId = 50))
        assertEquals(R.string.compose_title_draft, composeTitle(draft.state.value))
    }

    // JMAP identities (#1661).

    private val annId = ComposeIdentity("i-ann", "ann@example.org")
    private val adminId = ComposeIdentity("i-admin", "admin@example.org")
    private val boId = ComposeIdentity("i-bo", "bo@example.net")

    private fun identity(
        id: ComposeIdentity,
        name: String,
        signature: String = "",
        bcc: List<String> = emptyList(),
        wildcard: Boolean = false,
    ) = IdentitySummary(
        identityId = id.identityId,
        name = name,
        email = id.email,
        isWildcard = wildcard,
        bcc = bcc,
        replyTo = emptyList(),
        signature = signature,
    )

    /** An account with two identities and a wildcard; the admin one sends a copy to the log. */
    private fun identityCore(account: Long = 1) =
        FakeCore().apply {
            identities =
                mapOf(
                    account to
                        listOf(
                            identity(annId, "Ann", signature = "Ann"),
                            identity(adminId, "Admin", signature = "Admin desk", bcc = listOf("log@example.org")),
                            identity(ComposeIdentity("i-any", "*@example.org"), "", wildcard = true),
                        ),
                )
            defaultIdentities = mapOf(account to annId)
        }

    @Test
    fun theFromPickerListsEachIdentityButNeverAWildcard() {
        val vm = started(identityCore())
        val s = vm.state.value
        assertEquals(
            listOf("Ann <ann@example.org>", "Admin <admin@example.org>"),
            s.fromChoices.map { plain(it.label) },
        )
        assertTrue("one account, two identities", s.showFromPicker)
        assertEquals("a new message starts as the default identity", annId, s.identity)
        assertEquals("Ann <ann@example.org>", s.selectedFrom?.label?.let(::plain))
        assertEquals("its signature", "\n\n-- \nAnn", s.body)
    }

    @Test
    fun oneIdentityHidesTheFromPicker() {
        val core =
            FakeCore().apply {
                identities = mapOf(1L to listOf(identity(annId, "Ann")))
                defaultIdentities = mapOf(1L to annId)
            }
        val s = started(core).state.value
        assertEquals(1, s.fromChoices.size)
        assertFalse(s.showFromPicker)
        assertEquals(annId, s.identity)
    }

    @Test
    fun anAccountWithoutIdentitiesIsOneChoice() {
        val s = started().state.value
        val ann = addressLabel("Ann", "ann@example.org")
        assertEquals(listOf(FromChoice(1, null, ann, ann)), s.fromChoices)
        assertNull(s.identity)
        assertFalse(s.showFromPicker)
    }

    @Test
    fun aFromThatIsNotAnIdentitySaysSo() {
        // #1661: the core refuses a From no identity of the account covers; the user is told that, in plain words.
        val core = identityCore().apply { outcome = { throw SendFailure.InvalidSender() } }
        val vm = started(core)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.send()
        assertEquals(ComposeError.SENDER_NOT_IDENTITY, vm.state.value.error)
        assertEquals(R.string.compose_error_sender_not_identity, errorText(ComposeError.SENDER_NOT_IDENTITY))
    }

    @Test
    fun aPrefilledMessageStartsAsTheDefaultIdentityWithoutASignature() {
        // #1680 review: an unsubscribe mail (a prefill) is a new message too, so it starts as the default identity.
        val vm = viewModel(identityCore())
        vm.start(1, prefill = ComposePrefill(to = "unsub@example.net", subject = "unsubscribe"))
        val s = vm.state.value
        assertEquals(annId, s.identity)
        assertEquals("", s.body)
    }

    // Shares and mail links from other apps (#1341).

    private val shared =
        ComposePrefill(
            to = "to@example.net",
            subject = "Shared",
            body = "Look at this",
            cc = listOf("cc@example.net"),
            bcc = listOf("bcc@example.net"),
            attachments = listOf("content://org.example.files/a.pdf"),
            signature = true,
        )

    private fun sharedFile() = ComposeAttachment("a.pdf", "application/pdf", byteArrayOf(1, 2, 3))

    @Test
    fun aShareFillsEveryFieldWithTheSignatureAndShowsCcAndBcc() {
        // Path 4: the chips, subject, body and signature, and the files waiting to be read in.
        val vm = viewModel(identityCore())
        vm.start(1, prefill = shared)
        val s = vm.state.value
        assertEquals(listOf("to@example.net"), s.to.chips.map { it.email })
        assertEquals(listOf("cc@example.net"), s.cc.chips.map { it.email })
        assertEquals(listOf("bcc@example.net"), s.bcc.chips.map { it.email })
        assertTrue("a Cc or Bcc from a share is never hidden", s.showCcBcc)
        assertEquals("Shared", s.subject)
        assertEquals("Look at this\n\n-- \nAnn", s.body)
        assertEquals(annId, s.identity)
        assertEquals(listOf("content://org.example.files/a.pdf"), s.sharedFiles)
    }

    @Test
    fun anEmptyShareStartsAsANewMessageWithTheSignatureAndNoChip() {
        val vm = viewModel(identityCore())
        vm.start(1, prefill = ComposePrefill(to = "", signature = true))
        val s = vm.state.value
        assertEquals(emptyList<String>(), s.to.chips.map { it.email })
        assertFalse(s.showCcBcc)
        assertEquals("\n\n-- \nAnn", s.body)
        assertNull(s.sharedFiles)
    }

    @Test
    fun aSharesFilesAreAddedOnceEvenIfTheReadFinishesTwice() {
        // A rotation during the read starts it again: the second result adds nothing, and says nothing.
        val vm = viewModel(identityCore())
        vm.start(1, prefill = shared)
        val links = vm.state.value.sharedFiles!!
        vm.sharedFilesRead(links, picked(sharedFile()))
        vm.sharedFilesRead(links, picked(sharedFile()))
        assertEquals(
            listOf("a.pdf"),
            vm.state.value.attachments
                .map { it.filename },
        )
        assertNull(vm.state.value.sharedFiles)
        assertNull("no \"already attached\" notice", vm.state.value.attachNotice)
        // Started again with the same share (a rotation): nothing is waiting to be read again.
        vm.start(1, prefill = shared)
        assertNull(vm.state.value.sharedFiles)
        assertEquals(1, vm.state.value.attachments.size)
    }

    @Test
    fun aSharesRefusedFilesAreListed() {
        val vm = viewModel(identityCore())
        vm.start(1, prefill = shared)
        val refused = listOf(RefusedFile("x", RefusedReason.NOT_ALLOWED), RefusedFile("y", RefusedReason.TOO_MANY))
        vm.sharedFilesRead(vm.state.value.sharedFiles!!, picked(refused = refused))
        assertEquals(refused, vm.state.value.attachNotice)
    }

    @Test
    fun aSharesLeftOutLinksAreCountedInTheNoticeUntilDismissed() {
        // #1956: 9 links never reached Compose; the notice says so, with or without a refused file of its own.
        val vm = viewModel(identityCore())
        vm.start(1, prefill = shared.copy(droppedFiles = 9))
        assertEquals(9, vm.state.value.attachDropped)
        vm.sharedFilesRead(vm.state.value.sharedFiles!!, picked(sharedFile()))
        assertEquals(9, vm.state.value.attachDropped)
        assertNull(vm.state.value.attachNotice)
        // A rotation starts the same share again: the count is the same, not added again.
        vm.start(1, prefill = shared.copy(droppedFiles = 9))
        assertEquals(9, vm.state.value.attachDropped)
        vm.dismissAttachNotice()
        assertEquals(0, vm.state.value.attachDropped)
    }

    @Test
    fun aShareWithNothingLeftOutHasNoCount() {
        val vm = viewModel(identityCore())
        vm.start(1, prefill = shared)
        assertEquals(0, vm.state.value.attachDropped)
    }

    @Test
    fun aLaterPickReplacesTheLeftOutCountWithTheNotice() {
        val vm = viewModel(identityCore())
        vm.start(1, prefill = shared.copy(droppedFiles = 9))
        vm.sharedFilesRead(vm.state.value.sharedFiles!!, picked(sharedFile()))
        vm.filesPicked(listOf("content://picker/1"))
        vm.pickedFilesRead(vm.state.value.pickedFiles!!, picked(pickedFile()))
        assertEquals(0, vm.state.value.attachDropped)
    }

    @Test
    fun sendWaitsForTheSharedFilesAndTheyCountAsContent() {
        // #1341 review: sent while they were read, the message went without them; closed, it was dropped unasked.
        val vm = viewModel(identityCore())
        vm.start(1, prefill = ComposePrefill(to = "to@example.net", attachments = shared.attachments))
        assertFalse(vm.state.value.canSend)
        assertTrue(vm.state.value.hasContent)
        vm.sharedFilesRead(vm.state.value.sharedFiles!!, picked(sharedFile()))
        assertTrue(vm.state.value.canSend)
    }

    @Test
    fun closingWhileTheSharedFilesAreReadSavesTheDraftWithThem() {
        // #1341 review: closed before the read ended, it said "Draft saved" and the draft had no files.
        val core = identityCore()
        val vm = viewModel(core)
        vm.start(1, prefill = shared)
        vm.requestClose()
        assertNull("waits for the read", vm.state.value.result)
        assertTrue(core.drafts.isEmpty())
        vm.sharedFilesRead(vm.state.value.sharedFiles!!, picked(sharedFile()))
        assertEquals(ComposeResult.SavedDraft, vm.state.value.result)
        assertEquals(
            listOf("a.pdf"),
            core.drafts.values
                .single()
                .attachments
                .map { it.filename },
        )
    }

    @Test
    fun theFirstCloseWhileFilesAreReadIsAnsweredWithANotice() {
        // #1959: Back during the read looked ignored. (#2041: a second press now leaves, see below.)
        val core = identityCore()
        val vm = viewModel(core)
        vm.start(1, prefill = shared)
        vm.requestClose()
        val notices = vm.notices.items.value
        assertEquals(listOf(ComposeNotice.CLOSE_AFTER_FILES), notices.map { it.value })
        assertNull("waits for the read", vm.state.value.result)
        vm.sharedFilesRead(vm.state.value.sharedFiles!!, picked(sharedFile()))
        assertEquals(ComposeResult.SavedDraft, vm.state.value.result)
        assertEquals("saved once", 1, core.drafts.size)
    }

    @Test
    fun aSecondBackWhileASharesFilesAreReadClosesWithoutThemAndSavesTheRest() {
        // #2041: the person asked to leave twice; waiting out a 30 s read is not an answer.
        val core = identityCore()
        val vm = viewModel(core)
        vm.start(1, prefill = ComposePrefill(to = "to@example.net", attachments = shared.attachments))
        val links = vm.state.value.sharedFiles!!
        vm.onBodyChange("hello")
        vm.requestClose()
        assertNull(vm.state.value.result)
        vm.requestClose()
        assertEquals(ComposeResult.LeftWithoutFiles(true), vm.state.value.result)
        assertFalse(vm.state.value.closeWhenRead)
        assertNull(vm.state.value.sharedFiles)
        val draft = core.drafts.values.single()
        assertTrue("the draft has no files", draft.attachments.isEmpty())
        // The read ends late: its result is ignored.
        vm.sharedFilesRead(links, picked(sharedFile()))
        val attached = vm.state.value.attachments
        assertTrue(attached.isEmpty())
        assertEquals(1, core.drafts.size)
    }

    @Test
    fun aSecondBackWhileAPickIsReadWithNothingElseToKeepClosesWithoutTheFiles() {
        val core = FakeCore()
        val vm = readyToSend(core)
        vm.filesPicked(listOf(link))
        vm.requestClose()
        vm.requestClose()
        assertEquals(ComposeResult.LeftWithoutFiles(true), vm.state.value.result)
        assertNull(vm.state.value.pickedFiles)
        vm.pickedFilesRead(listOf(link), picked(pickedFile()))
        val attached = vm.state.value.attachments
        assertTrue(attached.isEmpty())
    }

    @Test
    fun aSecondBackOnAShareOfOnlyFilesSavesNothing() {
        // #2873 review: the files left out still counted, so an empty draft was saved, "Draft saved" with it.
        val core = identityCore()
        val vm = viewModel(core)
        vm.start(1, prefill = ComposePrefill(to = "", attachments = shared.attachments))
        vm.requestClose()
        vm.requestClose()
        assertEquals(ComposeResult.LeftWithoutFiles(false), vm.state.value.result)
        assertTrue("no draft: ${core.drafts}", core.drafts.isEmpty())
    }

    @Test
    fun aSecondBackOnAnUntouchedShareKeepsItsText() {
        // #2873 self-review: dropping the files made the share unedited, so its text was lost with them.
        val core = identityCore()
        val vm = viewModel(core)
        vm.start(1, prefill = shared)
        vm.requestClose()
        vm.requestClose()
        assertEquals(ComposeResult.LeftWithoutFiles(true), vm.state.value.result)
        val saved = core.drafts.values.single()
        assertEquals("Shared", saved.subject)
    }

    @Test
    fun aFailedSaveAfterASecondBackPutsTheFilesBack() {
        // #2873 self-review: Keep editing after the save failed left Compose open with the files silently gone.
        val core = GatedSaves(identityCore())
        val vm = viewModel(core)
        vm.start(1, prefill = shared)
        val links = vm.state.value.sharedFiles!!
        vm.onBodyChange("typed")
        vm.requestClose()
        core.fail = true
        vm.requestClose()
        assertTrue(vm.state.value.confirmingDiscard)
        assertEquals(links, vm.state.value.sharedFiles)
        assertFalse(vm.state.value.filesLeftOut)
        vm.keepEditing()
        vm.sharedFilesRead(links, picked(sharedFile()))
        assertNull("stays open", vm.state.value.result)
        assertEquals(
            listOf("a.pdf"),
            vm.state.value.attachments
                .map { it.filename },
        )
    }

    @Test
    fun aPickWhileASecondBacksSaveRunsIsNotTaken() {
        // #2873 self-review: it was neither read nor saved, and the close said plain "Draft saved".
        val core = GatedSaves(identityCore())
        val vm = viewModel(core)
        vm.start(1, prefill = shared)
        vm.onBodyChange("typed")
        vm.requestClose()
        core.gate = CompletableDeferred()
        vm.requestClose()
        vm.filesPicked(listOf(link))
        assertNull(vm.state.value.pickedFiles)
        core.gate!!.complete(Unit)
        assertEquals(ComposeResult.LeftWithoutFiles(true), vm.state.value.result)
    }

    @Test
    fun formattingAfterBackTakesBackTheCloseThatWaitsForFiles() {
        // #2873 self-review: bold, a link or plain text only after Back still let the read's end close Compose.
        val edits: List<(ComposeViewModel) -> Unit> =
            listOf(
                { it.format(0, 4, InlineFormat.BOLD) },
                { it.link(0, 4, "https://example.org") },
                { it.setPlainTextOnly(true) },
            )
        for ((i, edit) in edits.withIndex()) {
            val vm = viewModel(identityCore())
            vm.start(1, prefill = shared)
            vm.requestClose()
            edit(vm)
            assertFalse("edit $i clears the wait", vm.state.value.closeWhenRead)
            vm.sharedFilesRead(vm.state.value.sharedFiles!!, picked(sharedFile()))
            assertNull("edit $i: stays open", vm.state.value.result)
        }
    }

    @Test
    fun anAddressTypedThenCommittedKeepsTheCloseThatWaitsForFiles() {
        // #2873 self-review: focus leaving To made a chip of it, which took back the close.
        val vm = viewModel(identityCore())
        vm.start(1, prefill = shared)
        vm.onRecipientInput(RecipientField.TO, "bob@example.org")
        vm.requestClose()
        vm.commitRecipient(RecipientField.TO)
        assertTrue(vm.state.value.closeWhenRead)
        vm.sharedFilesRead(vm.state.value.sharedFiles!!, picked(sharedFile()))
        assertEquals(ComposeResult.SavedDraft, vm.state.value.result)
    }

    /** A core whose draft saves wait for [gate] when one is set, and then fail when [fail] says so. */
    private class GatedSaves(
        val fake: FakeCore,
    ) : ComposeCore by fake {
        var gate: CompletableDeferred<Unit>? = null
        var fail = false

        override suspend fun saveDraft(
            draftId: Long?,
            draft: ComposeDraft,
        ): Long {
            gate?.await()
            if (fail) throw DraftFailure.Storage()
            return fake.saveDraft(draftId, draft)
        }
    }

    @Test
    fun aReadEndingWhileTheSecondBacksSaveWaitsIsNotAdded() {
        // #2873 review: the reads stayed until the save ended, so one ending meanwhile was attached and saved under
        // "The files were not added".
        val core = GatedSaves(identityCore())
        val vm = viewModel(core)
        vm.start(1, prefill = shared)
        val links = vm.state.value.sharedFiles!!
        vm.onBodyChange("typed")
        vm.requestClose()
        core.gate = CompletableDeferred()
        vm.requestClose()
        assertNull("the save waits", vm.state.value.result)
        vm.sharedFilesRead(links, picked(sharedFile()))
        val attached = vm.state.value.attachments
        assertTrue("ignored", attached.isEmpty())
        core.gate!!.complete(Unit)
        assertEquals(ComposeResult.LeftWithoutFiles(true), vm.state.value.result)
        assertTrue(
            "saved without them",
            core.fake.drafts.values
                .single()
                .attachments
                .isEmpty(),
        )
    }

    @Test
    fun aThirdBackDuringTheSecondBacksSaveDoesNotWaitAgain() {
        // #2873 review: it armed the wait again, so a failed save left the discard question and a waiting close both on.
        val core = GatedSaves(identityCore())
        val vm = viewModel(core)
        vm.start(1, prefill = shared)
        vm.onBodyChange("typed")
        vm.requestClose()
        core.gate = CompletableDeferred()
        core.fail = true
        vm.requestClose()
        vm.requestClose()
        assertFalse("no wait again", vm.state.value.closeWhenRead)
        assertTrue(
            vm.notices.items.value
                .none { it.value == ComposeNotice.CLOSE_AFTER_FILES },
        )
        core.gate!!.complete(Unit)
        assertTrue(vm.state.value.confirmingDiscard)
        assertFalse("never both", vm.state.value.closeWhenRead)
        assertNull(vm.state.value.result)
    }

    @Test
    fun anEditThatChangesNothingKeepsTheCloseThatWaitsForFiles() {
        // #2873 review: a stale echo of the body, a late edit that couldn't be placed, or a blank address committed
        // as focus left a field took back the close the person asked for, so Compose stayed open.
        val edits: List<(ComposeViewModel) -> Unit> =
            listOf(
                { it.onBodyChange(it.state.value.body) },
                { it.onBodyChange("x", baseRevision = -1) },
                { it.commitRecipient(RecipientField.TO) },
                { it.commitRecipient(RecipientField.CC) },
            )
        for ((i, edit) in edits.withIndex()) {
            val vm = viewModel(identityCore())
            vm.start(1, prefill = shared)
            vm.requestClose()
            edit(vm)
            assertTrue("edit $i keeps the wait", vm.state.value.closeWhenRead)
            vm.sharedFilesRead(vm.state.value.sharedFiles!!, picked(sharedFile()))
            assertNotNull("edit $i: closes", vm.state.value.result)
        }
    }

    @Test
    fun keepingEditingAfterDiscardTakesBackACloseThatWaitsForFiles() {
        // #2041: Back, then More options > Discard > Keep editing: the end of the read closed Compose mid-sentence.
        val core = identityCore()
        val vm = viewModel(core)
        vm.start(1, prefill = shared)
        vm.requestClose()
        assertTrue(vm.state.value.closeWhenRead)
        vm.requestDiscard()
        assertFalse("never both", vm.state.value.closeWhenRead && vm.state.value.confirmingDiscard)
        vm.keepEditing()
        assertFalse(vm.state.value.closeWhenRead)
        vm.sharedFilesRead(vm.state.value.sharedFiles!!, picked(sharedFile()))
        assertNull("stays open", vm.state.value.result)
        assertEquals(
            listOf("a.pdf"),
            vm.state.value.attachments
                .map { it.filename },
        )
    }

    @Test
    fun anEditAfterBackTakesBackTheCloseThatWaitsForFiles() {
        // #2041: each edit entry point, then the read ends: Compose stays open with the files.
        val edits: List<(ComposeViewModel) -> Unit> =
            listOf(
                { it.onBodyChange("typed") },
                { it.onSubjectChange("Subject") },
                { it.onRecipientInput(RecipientField.TO, "x@example.net") },
                { it.removeAttachment(0) },
                { it.setPriority(Priority.HIGH) },
                { it.setRequestReadReceipt(true) },
            )
        for ((i, edit) in edits.withIndex()) {
            val vm = viewModel(identityCore())
            vm.start(1, prefill = ComposePrefill(to = "to@example.net", attachments = shared.attachments))
            vm.addAttachments(picked(pickedFile()))
            vm.requestClose()
            assertTrue("edit $i: waits", vm.state.value.closeWhenRead)
            edit(vm)
            assertFalse("edit $i clears the wait", vm.state.value.closeWhenRead)
            vm.sharedFilesRead(vm.state.value.sharedFiles!!, picked(sharedFile()))
            assertNull("edit $i: stays open", vm.state.value.result)
        }
    }

    @Test
    fun aCloseAfterAnEditWaitsAgainAndClosesWhenTheReadEnds() {
        // #2041 tricky input: Back, an edit, Back again: waits (the second Back is the first of a new wait).
        val core = identityCore()
        val vm = viewModel(core)
        vm.start(1, prefill = shared)
        vm.requestClose()
        vm.onBodyChange("typed")
        vm.requestClose()
        assertNull("waits, as the first Back", vm.state.value.result)
        assertTrue(vm.state.value.closeWhenRead)
        vm.sharedFilesRead(vm.state.value.sharedFiles!!, picked(sharedFile()))
        assertEquals(ComposeResult.SavedDraft, vm.state.value.result)
    }

    @Test
    fun closingWithNoFilesBeingReadPostsNoNotice() {
        // #1959: Back with nothing being read is unchanged.
        val vm = viewModel(identityCore())
        vm.start(1, prefill = ComposePrefill(to = "to@example.net"))
        vm.requestClose()
        val notices = vm.notices.items.value
        assertTrue(notices.isEmpty())
    }

    @Test
    fun closingWhileTheSharedFilesAreReadStaysOpenWhenOneIsLeftOut() {
        // #1341 review (self-review): closing at once would hide the notice that a file wasn't attached.
        val core = identityCore()
        val vm = viewModel(core)
        vm.start(1, prefill = shared)
        vm.requestClose()
        vm.sharedFilesRead(
            vm.state.value.sharedFiles!!,
            PickedFiles(listOf(sharedFile()), listOf(RefusedFile("b.pdf", RefusedReason.UNREADABLE))),
        )
        assertNull(vm.state.value.result)
        assertEquals(
            listOf("b.pdf"),
            vm.state.value.attachNotice
                ?.map { it.name },
        )
        assertFalse(vm.state.value.closeWhenRead)
    }

    @Test
    fun aCloseNoticeNotShownYetGoesWhenTheWaitEndsWithAFileLeftOut() {
        // #2025 review: the read ended with a file left out before the screen took the notice, which then said
        // "Saving the draft once the files are added" beside the refusal, and nothing closed.
        val vm = viewModel(identityCore())
        vm.start(1, prefill = shared)
        vm.requestClose()
        vm.sharedFilesRead(
            vm.state.value.sharedFiles!!,
            PickedFiles(listOf(sharedFile()), listOf(RefusedFile("b.pdf", RefusedReason.UNREADABLE))),
        )
        assertTrue(
            vm.notices.items.value
                .isEmpty(),
        )
    }

    @Test
    fun aCloseNoticeNotShownYetIsntCarriedToTheNextMessage() {
        // #2025 review: reset() kept it, so the next Compose opened with it.
        val vm = viewModel(identityCore())
        vm.start(1, prefill = shared)
        vm.requestClose()
        vm.reset()
        assertTrue(
            vm.notices.items.value
                .isEmpty(),
        )
    }

    @Test
    fun aClosedShareIsADraftWithItsCcBccAndFiles() {
        // Path 5: closed, saved to Drafts, reopened.
        val core = identityCore()
        val vm = viewModel(core)
        vm.start(1, prefill = shared)
        vm.sharedFilesRead(vm.state.value.sharedFiles!!, picked(sharedFile()))
        vm.requestClose()
        assertEquals(ComposeResult.SavedDraft, vm.state.value.result)
        val (id, saved) = core.drafts.entries.single()
        assertEquals(listOf("to@example.net"), saved.to)
        assertEquals(listOf("cc@example.net"), saved.cc)
        assertEquals(listOf("bcc@example.net"), saved.bcc)
        assertEquals(listOf("a.pdf"), saved.attachments.map { it.filename })
        val reopened = viewModel(core).apply { start(1, draft = DraftRequest(draftId = id)) }
        val s = reopened.state.value
        assertEquals(listOf("cc@example.net"), s.cc.chips.map { it.email })
        assertEquals(listOf("bcc@example.net"), s.bcc.chips.map { it.email })
        assertEquals(listOf("a.pdf"), s.attachments.map { it.filename })
        assertNull(s.sharedFiles)
    }

    @Test
    fun aSentShareGoesToItsToCcAndBcc() {
        // Path 6.
        val core = identityCore()
        val vm = viewModel(core)
        vm.start(1, prefill = shared)
        vm.sharedFilesRead(vm.state.value.sharedFiles!!, picked(sharedFile()))
        vm.send()
        assertEquals(listOf("to@example.net"), core.sent?.to)
        assertEquals(listOf("cc@example.net"), core.sent?.cc)
        assertEquals(listOf("bcc@example.net"), core.sent?.bcc)
    }

    // Files picked with Attach, read after the picker returns (#1960).

    private val link = "content://org.example.files/document/a.txt"

    private fun pickedFile() = ComposeAttachment("a.txt", "text/plain", "hello".toByteArray())

    private fun readyToSend(core: FakeCore = FakeCore()) =
        started(core).apply { onRecipientInput(RecipientField.TO, "bob@example.net") }

    @Test
    fun sendIsOffWhileAPickIsReadAndNothingGoesOut() {
        // #1960: Send stayed on during the read, so the message could go without the file just chosen.
        val core = FakeCore()
        val vm = readyToSend(core)
        assertTrue(vm.state.value.canSend)
        vm.filesPicked(listOf(link))
        assertFalse("Send is off during a pick", vm.state.value.canSend)
        assertTrue(vm.state.value.hasContent)
        vm.send()
        vm.schedule(1_900_000_000)
        assertNull(core.sent)
        assertTrue(core.scheduled.isEmpty())
        assertNull(vm.state.value.result)
    }

    @Test
    fun aReadPickIsAttachedOnceAndSendComesBack() {
        val vm = readyToSend()
        vm.filesPicked(listOf(link))
        vm.pickedFilesRead(listOf(link), picked(pickedFile()))
        assertTrue(vm.state.value.canSend)
        assertNull(vm.state.value.pickedFiles)
        assertEquals(
            listOf("a.txt"),
            vm.state.value.attachments
                .map { it.filename },
        )
        // The same read ending again (a rotation started it again) adds nothing.
        vm.pickedFilesRead(listOf(link), picked(pickedFile()))
        assertEquals(1, vm.state.value.attachments.size)
        assertNull(vm.state.value.attachNotice)
    }

    @Test
    fun aCancelledPickerChangesNothing() {
        val vm = readyToSend()
        vm.filesPicked(emptyList())
        assertNull(vm.state.value.pickedFiles)
        assertTrue(vm.state.value.canSend)
    }

    @Test
    fun closingDuringAPickSavesTheDraftWithTheFileOnceItIsRead() {
        val core = FakeCore()
        val vm = readyToSend(core)
        vm.filesPicked(listOf(link))
        vm.requestClose()
        assertNull("waits for the read", vm.state.value.result)
        assertTrue(core.drafts.isEmpty())
        vm.pickedFilesRead(listOf(link), picked(pickedFile()))
        assertEquals(ComposeResult.SavedDraft, vm.state.value.result)
        val saved = core.drafts.values.single()
        assertEquals(listOf("a.txt"), saved.attachments.map { it.filename })
        assertEquals("hello", String(saved.attachments.single().bytes))
    }

    @Test
    fun closingDuringAPickStaysOpenWhenAFileIsRefused() {
        val core = FakeCore()
        val vm = readyToSend(core)
        vm.filesPicked(listOf(link))
        vm.requestClose()
        vm.pickedFilesRead(listOf(link), picked(refused = listOf(RefusedFile("a.txt", RefusedReason.UNREADABLE))))
        assertNull(vm.state.value.result)
        assertEquals(
            listOf("a.txt"),
            vm.state.value.attachNotice
                ?.map { it.name },
        )
        assertFalse(vm.state.value.closeWhenRead)
        assertTrue(vm.state.value.canSend)
    }

    @Test
    fun closingDuringAPickOfAFileAlreadyAttachedStaysOpenWithItsNotice() {
        // #1960 review: a refusal made while attaching (not by the reader) keeps Compose open too.
        val core = FakeCore()
        val vm = readyToSend(core)
        vm.addAttachments(picked(pickedFile()))
        vm.filesPicked(listOf(link))
        vm.requestClose()
        vm.pickedFilesRead(listOf(link), picked(pickedFile()))
        assertNull(vm.state.value.result)
        assertEquals(
            listOf(RefusedReason.ALREADY_ATTACHED),
            vm.state.value.attachNotice
                ?.map { it.reason },
        )
        assertFalse(vm.state.value.closeWhenRead)
    }

    @Test
    fun aRefusalFromTheFirstOfTwoReadsIsStillNamedWhenTheSecondEnds() {
        // #1960 review: the read ending second adds to the notice instead of wiping it, so the close it stopped
        // is explained.
        val core = identityCore()
        val vm = viewModel(core)
        vm.start(1, prefill = shared)
        vm.filesPicked(listOf(link))
        vm.requestClose()
        vm.sharedFilesRead(
            vm.state.value.sharedFiles!!,
            picked(refused = listOf(RefusedFile("a.pdf", RefusedReason.UNREADABLE))),
        )
        vm.pickedFilesRead(listOf(link), picked(pickedFile()))
        assertNull(vm.state.value.result)
        assertEquals(
            listOf("a.pdf"),
            vm.state.value.attachNotice
                ?.map { it.name },
        )
        assertEquals(
            listOf("a.txt"),
            vm.state.value.attachments
                .map { it.filename },
        )
    }

    @Test
    fun aPickAfterOverlappingReadsEndedReplacesTheNoticeAgain() {
        val core = identityCore()
        val vm = viewModel(core)
        vm.start(1, prefill = shared)
        vm.filesPicked(listOf(link))
        vm.sharedFilesRead(
            vm.state.value.sharedFiles!!,
            picked(refused = listOf(RefusedFile("a.pdf", RefusedReason.UNREADABLE))),
        )
        vm.pickedFilesRead(listOf(link), picked(pickedFile()))
        val later = "content://org.example.files/document/c.txt"
        vm.filesPicked(listOf(later))
        vm.pickedFilesRead(listOf(later), picked(refused = listOf(RefusedFile("c.txt", RefusedReason.UNREADABLE))))
        assertEquals(
            listOf("c.txt"),
            vm.state.value.attachNotice
                ?.map { it.name },
        )
    }

    @Test
    fun closingWaitsForBothAShareAndAPick() {
        // #1960: the read that ends first mustn't close Compose while the other still runs.
        val core = identityCore()
        val vm = viewModel(core)
        vm.start(1, prefill = shared)
        vm.filesPicked(listOf(link))
        vm.requestClose()
        vm.sharedFilesRead(vm.state.value.sharedFiles!!, picked(sharedFile()))
        assertNull("the pick is still read", vm.state.value.result)
        assertTrue(core.drafts.isEmpty())
        vm.pickedFilesRead(listOf(link), picked(pickedFile()))
        assertEquals(ComposeResult.SavedDraft, vm.state.value.result)
        assertEquals(
            listOf("a.pdf", "a.txt"),
            core.drafts.values
                .single()
                .attachments
                .map { it.filename },
        )
    }

    @Test
    fun closingWaitsForBothWhenThePickEndsFirst() {
        val core = identityCore()
        val vm = viewModel(core)
        vm.start(1, prefill = shared)
        vm.filesPicked(listOf(link))
        vm.requestClose()
        vm.pickedFilesRead(listOf(link), picked(pickedFile()))
        assertNull("the share is still read", vm.state.value.result)
        vm.sharedFilesRead(vm.state.value.sharedFiles!!, picked(sharedFile()))
        assertEquals(ComposeResult.SavedDraft, vm.state.value.result)
    }

    @Test
    fun aSecondPickDuringTheFirstReadAttachesBothOnce() {
        val vm = readyToSend()
        val second = "content://org.example.files/document/b.txt"
        vm.filesPicked(listOf(link))
        vm.filesPicked(listOf(second))
        assertEquals(listOf(link, second), vm.state.value.pickedFiles)
        // The first read's result is for a list no longer waiting: the read started again with both takes it.
        vm.pickedFilesRead(listOf(link), picked(pickedFile()))
        assertFalse(vm.state.value.canSend)
        assertTrue(
            vm.state.value.attachments
                .isEmpty(),
        )
        val b = ComposeAttachment("b.txt", "text/plain", "world".toByteArray())
        vm.pickedFilesRead(listOf(link, second), picked(pickedFile(), b))
        assertTrue(vm.state.value.canSend)
        assertEquals(
            listOf("a.txt", "b.txt"),
            vm.state.value.attachments
                .map { it.filename },
        )
    }

    @Test
    fun aPickReadEndingAfterResetAttachesNothingToTheNextMessage() {
        val vm = readyToSend()
        vm.filesPicked(listOf(link))
        vm.reset()
        assertNull(vm.state.value.pickedFiles)
        vm.start(1)
        vm.pickedFilesRead(listOf(link), picked(pickedFile()))
        assertTrue(
            vm.state.value.attachments
                .isEmpty(),
        )
    }

    @Test
    fun aShareForAnAccountThatIsGoneGetsTheFallbackAccountsSignature() {
        // As fallingBackFromARemovedAccountGivesTheFallbackAccountsSignature: account 1 is gone when the account
        // list loads, and its late signature is dropped. A share is a message to a person, so account 2's goes in
        // (an unsubscribe prefill gets none there).
        val scheduler = steppedScheduler()
        val first = CompletableDeferred<Unit>()
        val core =
            FakeCore().apply {
                accounts = listOf(AccountSummary(2, "bea@example.org", "Bea"))
                signatures = mapOf(1L to "Ann", 2L to "Bea")
                signatureGates[1L] = first
            }
        val vm = viewModel(core)
        vm.start(1, prefill = shared)
        scheduler.runCurrent()
        assertEquals(2L, vm.state.value.fromAccountId)
        first.complete(Unit)
        scheduler.runCurrent()
        assertEquals("Look at this\n\n-- \nBea", vm.state.value.body)
        assertEquals("Bea", vm.state.value.signature)
    }

    @Test
    fun theChosenIdentityInAnotherCaseIsStillTheSameLine() {
        // #1680 review: the picker matches an identity ignoring the address's case, and so does choosing it.
        val vm = started(identityCore())
        val choices = vm.state.value.fromChoices
        val line = choices.first { it.identity == annId }
        vm.onFromChoice(line.copy(identity = annId.copy(email = "ANN@example.org")))
        assertEquals(annId, vm.state.value.identity)
    }

    @Test
    fun signingAsAKeylessAliasSaysSoInPlainWords() {
        // #1661, #1677: the core won't sign as an alias without a key of its own; the user is told what to do.
        val core = identityCore().apply { outcome = { throw SendFailure.NoKeyForAlias() } }
        val vm = started(core)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.send()
        assertEquals(ComposeError.NO_KEY_FOR_ALIAS, vm.state.value.error)
        assertEquals(R.string.compose_error_no_key_for_alias, errorText(ComposeError.NO_KEY_FOR_ALIAS))
    }

    @Test
    fun anInvalidSenderWithoutAnIdentityKeepsTheAccountText() {
        val core = FakeCore().apply { outcome = { throw SendFailure.InvalidSender() } }
        val vm = started(core)
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.send()
        assertEquals(ComposeError.INVALID_SENDER, vm.state.value.error)
    }

    @Test
    fun switchingIdentitySwapsAnUneditedSignatureAndItsBcc() {
        val vm = started(identityCore())
        vm.onRecipientInput(RecipientField.BCC, "me@example.net,")
        vm.onFromChoice(vm.state.value.fromChoices[1])
        var s = vm.state.value
        assertEquals(adminId, s.identity)
        assertEquals("\n\n-- \nAdmin desk", s.body)
        assertEquals(
            "the user's own Bcc stays",
            listOf("me@example.net", "log@example.org"),
            s.bcc.chips.map { it.text },
        )
        assertTrue("the Bcc is shown", s.showCcBcc)

        vm.onFromChoice(s.fromChoices[0])
        s = vm.state.value
        assertEquals(annId, s.identity)
        assertEquals("\n\n-- \nAnn", s.body)
        assertEquals("the admin copy goes with it", listOf("me@example.net"), s.bcc.chips.map { it.text })
    }

    @Test
    fun anEditedSignatureStaysWhenTheIdentityChanges() {
        val vm = started(identityCore())
        vm.onBodyChange("Hi\n\n-- \nAnn, by hand")
        vm.onFromChoice(vm.state.value.fromChoices[1])
        assertEquals("Hi\n\n-- \nAnn, by hand", vm.state.value.body)
        assertEquals(adminId, vm.state.value.identity)
    }

    @Test
    fun aReplyToTheAdminAddressStartsAsAdminWithItsBcc() {
        val core =
            identityCore(account = 2).apply {
                accounts =
                    listOf(AccountSummary(1, "ann@example.org", "Ann"), AccountSummary(2, "bo@example.net", "Bo"))
                replyIdentity = adminId
            }
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        val s = vm.state.value
        assertEquals(2L, s.fromAccountId)
        assertEquals(adminId, s.identity)
        assertEquals("Admin <admin@example.org>", s.selectedFrom?.label?.let(::plain))
        assertTrue("its signature, above the quote: ${s.body}", s.body.startsWith("\n\n-- \nAdmin desk\n"))
        assertEquals(listOf("log@example.org"), s.bcc.chips.map { it.text })
        // Two accounts: the identities are offered under their account.
        assertEquals(
            listOf("Ann <ann@example.org>", "Ann <ann@example.org>", "Admin <admin@example.org>"),
            s.fromChoices.map { plain(it.label) },
        )
        assertEquals(listOf(1L, 2L, 2L), s.fromChoices.map { it.accountId })
        assertEquals("Bo <bo@example.net>", plain(s.fromChoices[2].group))
    }

    @Test
    fun anAddressMatchedUnderAWildcardIsOfferedAsThatAddress() {
        val sales = ComposeIdentity("i-any", "sales@example.org")
        val core =
            identityCore(account = 2).apply {
                accounts = listOf(AccountSummary(2, "bo@example.net", "Bo"))
                replyIdentity = sales
            }
        val vm = viewModel(core)
        vm.start(2, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        val s = vm.state.value
        assertEquals(sales, s.identity)
        assertEquals("sales@example.org", s.selectedFrom?.label?.let(::plain))
        assertEquals(
            listOf("sales@example.org", "Ann <ann@example.org>", "Admin <admin@example.org>"),
            s.fromChoices.map { plain(it.label) },
        )
        assertTrue(s.fromChoices.none { plain(it.label).startsWith("*") })
        // Still offered after a switch away, so the reply can go back to the address it was written to.
        vm.onFromChoice(s.fromChoices[2])
        assertEquals(adminId, vm.state.value.identity)
        assertEquals(
            "sales@example.org",
            plain(
                vm.state.value.fromChoices[0]
                    .label,
            ),
        )
        vm.onFromChoice(vm.state.value.fromChoices[0])
        assertEquals(sales, vm.state.value.identity)
    }

    @Test
    fun anAddressTheUserTypedStaysWhenTheIdentityWithTheSameBccIsLeft() {
        val vm = started(identityCore())
        vm.onRecipientInput(RecipientField.BCC, "log@example.org,")
        vm.onFromChoice(vm.state.value.fromChoices[1])
        assertEquals(
            "not added twice",
            listOf("log@example.org"),
            vm.state.value.bcc.chips
                .map { it.text },
        )
        vm.onFromChoice(vm.state.value.fromChoices[0])
        assertEquals(
            "the user's own",
            listOf("log@example.org"),
            vm.state.value.bcc.chips
                .map { it.text },
        )
    }

    @Test
    fun aDraftKeepsItsIdentityAndSendCarriesIt() {
        val core = identityCore()
        val vm = started(core)
        vm.onFromChoice(vm.state.value.fromChoices[1])
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.requestClose()
        val id = core.drafts.keys.single()
        assertEquals(adminId, core.drafts[id]?.identity)

        val reopened = viewModel(core).apply { start(1, draft = DraftRequest(draftId = id)) }
        val s = reopened.state.value
        assertEquals(adminId, s.identity)
        assertEquals("the Bcc is the draft's, once", listOf("log@example.org"), s.bcc.chips.map { it.text })
        assertEquals("\n\n-- \nAdmin desk", s.body)
        // Its identity's Bcc is still known as the identity's: a switch takes it out.
        reopened.onFromChoice(s.fromChoices[0])
        assertTrue(
            reopened.state.value.bcc.chips
                .isEmpty(),
        )
        reopened.onFromChoice(reopened.state.value.fromChoices[1])
        reopened.send()
        assertEquals(adminId, core.sent?.identity)
    }

    @Test
    fun changingAccountDropsTheOldIdentityAndItsBcc() {
        val core =
            identityCore().apply {
                accounts =
                    listOf(AccountSummary(1, "ann@example.org", "Ann"), AccountSummary(2, "bo@example.net", "Bo"))
            }
        val vm = started(core)
        vm.onFromChoice(vm.state.value.fromChoices[1])
        assertEquals(
            listOf("log@example.org"),
            vm.state.value.bcc.chips
                .map { it.text },
        )
        vm.onFromChoice(
            vm.state.value.fromChoices
                .single { it.accountId == 2L },
        )
        val s = vm.state.value
        assertEquals(2L, s.fromAccountId)
        assertNull(s.identity)
        assertTrue(s.bcc.chips.isEmpty())
    }

    @Test
    fun aBccTheUserRemovesAndTypesAgainIsTheirsOnASwitch() {
        // #1680 review (blocking): removing the identity's Bcc chip makes it no longer the identity's, so the same
        // address typed again by hand stays when the identity changes.
        val vm = started(identityCore())
        vm.onFromChoice(vm.state.value.fromChoices[1])
        assertEquals(
            listOf("log@example.org"),
            vm.state.value.bcc.chips
                .map { it.text },
        )
        vm.removeRecipient(RecipientField.BCC, 0)
        vm.onRecipientInput(RecipientField.BCC, "log@example.org,")
        vm.onFromChoice(vm.state.value.fromChoices[0])
        assertEquals(annId, vm.state.value.identity)
        assertEquals(
            "typed by hand, kept",
            listOf("log@example.org"),
            vm.state.value.bcc.chips
                .map { it.text },
        )
    }

    @Test
    fun aBccChipTakenBackToEditIsTheUsersOnASwitch() {
        // #1680 review: Backspace puts the chip back as text; committed again, it is the user's own.
        val vm = started(identityCore())
        vm.onFromChoice(vm.state.value.fromChoices[1])
        vm.editLastRecipient(RecipientField.BCC)
        assertTrue(
            vm.state.value.identityBcc
                .isEmpty(),
        )
        vm.commitRecipient(RecipientField.BCC)
        vm.onFromChoice(vm.state.value.fromChoices[0])
        assertEquals(
            listOf("log@example.org"),
            vm.state.value.bcc.chips
                .map { it.text },
        )
    }

    @Test
    fun aFailedIdentityReadKeepsTheLastList() {
        // #1680 review: one transient failure on reopening the screen doesn't empty the picker.
        val core = identityCore()
        val vm = started(core)
        val before = vm.state.value.fromChoices
        assertEquals(2, before.size)
        core.identitiesFail = true
        vm.start(1)
        assertEquals(before, vm.state.value.fromChoices)
        assertEquals(annId, vm.state.value.identity)
    }

    @Test
    fun aPrefillThatFallsBackToAnotherAccountGetsItsIdentityButNoSignature() {
        // #1680 review: account 1 is gone, so From falls back to account 2; a message to a machine still gets no
        // signature there, only the default identity.
        val core =
            identityCore(account = 2).apply {
                accounts = listOf(AccountSummary(2, "bo@example.net", "Bo"))
            }
        val vm = viewModel(core)
        vm.start(1, prefill = ComposePrefill(to = "unsub@example.net", subject = "unsubscribe"))
        val s = vm.state.value
        assertEquals(2L, s.fromAccountId)
        assertEquals(annId, s.identity)
        assertEquals("", s.body)
        assertNull(s.signature)
    }

    @Test
    fun aPrefillForAnotherAccountsMessageStartsFromThatAccount() {
        // #1785: the unsubscribe email for account 2's message, opened in account 1's mailbox, starts From account 2,
        // as that account's default identity; the screen's account never stands in.
        val core =
            identityCore(account = 2).apply {
                accounts =
                    listOf(AccountSummary(1, "ann@example.org", "Ann"), AccountSummary(2, "bo@example.net", "Bo"))
            }
        val vm = viewModel(core)
        vm.start(1, prefill = ComposePrefill(to = "unsub@example.net", subject = "unsubscribe", accountId = 2))
        val s = vm.state.value
        assertEquals(2L, s.fromAccountId)
        assertEquals(annId, s.identity)
        assertEquals("", s.body)
    }

    @Test
    fun aPrefillForAnAccountThatIsGoneFallsBackAsAnyNewMessage() {
        // #1785: the message's account was removed meanwhile; From falls back to one that can send.
        val vm = viewModel(identityCore())
        vm.start(1, prefill = ComposePrefill(to = "unsub@example.net", subject = "unsubscribe", accountId = 9))
        assertEquals(1L, vm.state.value.fromAccountId)
    }

    @Test
    fun aFromPickedWhileIdentitiesAreReadStaysAfterAFallback() {
        // #1680 review: From falls back to account 2 and the identities are still being read; the identity the user
        // picks meanwhile isn't reset to the default when the read ends.
        val gate = CompletableDeferred<Unit>()
        val core =
            identityCore(account = 2).apply {
                accounts = listOf(AccountSummary(2, "bo@example.net", "Bo"))
                identitiesGate = gate
            }
        val vm = viewModel(core)
        vm.start(1)
        assertEquals(2L, vm.state.value.fromAccountId)
        vm.onFromChoice(FromChoice(2, adminId, "Admin <admin@example.org>", "Bo"))
        gate.complete(Unit)
        val s = vm.state.value
        assertEquals(2L, s.fromAccountId)
        assertEquals(adminId, s.identity)
    }

    @Test
    fun aReplyWithAPrefillThatFallsBackGetsNoSignature() {
        // #1680 review: start() treats a message with a prefill as one, reply or not; so does the fallback.
        val core =
            identityCore(account = 2).apply {
                accounts = listOf(AccountSummary(2, "bo@example.net", "Bo"))
            }
        val vm = viewModel(core)
        vm.start(
            1,
            reply = ReplyRequest(7, ReplyKind.REPLY, "On Monday Ann wrote:"),
            prefill = ComposePrefill(to = "unsub@example.net", subject = "unsubscribe"),
        )
        val s = vm.state.value
        assertEquals(2L, s.fromAccountId)
        assertEquals(annId, s.identity)
        assertNull(s.signature)
    }

    @Test
    fun aNewMessageWithOnlyItsIdentitysBccClosesWithoutADraft() {
        // #1680 review: the default identity's Bcc isn't typed content.
        val core =
            FakeCore().apply {
                identities = mapOf(1L to listOf(identity(adminId, "Admin", bcc = listOf("log@example.org"))))
                defaultIdentities = mapOf(1L to adminId)
            }
        val vm = started(core)
        assertEquals(
            listOf("log@example.org"),
            vm.state.value.bcc.chips
                .map { it.email },
        )
        vm.requestClose()
        assertEquals(ComposeResult.Closed, vm.state.value.result)
        assertTrue(core.drafts.isEmpty())
    }

    @Test
    fun everyAccountGetsAHeadingOnceIdentitiesAreGrouped() {
        // #1680 review: an IMAP account after a JMAP one has its own heading, not the JMAP account's.
        val jmap = AccountSummary(1, "ann@example.org", "Ann")
        val imap = AccountSummary(2, "bo@example.net", "Bo")
        val stored = identityCore().identities
        val choices = fromChoicesOf(listOf(jmap, imap), stored, null, null)
        assertEquals(listOf(1L, 1L, 2L), choices.map { it.accountId })
        assertEquals(
            listOf("Ann <ann@example.org>", null, "Bo <bo@example.net>"),
            choices.indices.map { fromHeadingAt(choices, it)?.let(::plain) },
        )
        // Accounts alone, without identities: no headings, as before.
        val plain = fromChoicesOf(listOf(jmap, imap), emptyMap(), null, null)
        assertEquals(listOf(null, null), plain.indices.map { fromHeadingAt(plain, it) })
    }

    @Test
    fun theClosedFromFieldNamesTheAccountWhenALabelRepeats() {
        // #1680 review: the same identity label in two accounts; the closed field says which one sends.
        val one = AccountSummary(1, "ann@example.org", "Ann")
        val two = AccountSummary(2, "bo@example.net", "Bo")
        val ann = listOf(identity(annId, "Ann"), identity(adminId, "Admin"))
        val choices = fromChoicesOf(listOf(one, two), mapOf(1L to ann, 2L to ann), null, null)
        assertTrue(fromNeedsAccount(choices, choices[0]))
        assertTrue(
            "whatever the case",
            fromNeedsAccount(choices, choices[2].copy(label = addressLabel("ANN", "ann@example.org"))),
        )
        val single = fromChoicesOf(listOf(one, two), mapOf(1L to ann), null, null)
        assertFalse(fromNeedsAccount(single, single[0]))
        assertFalse(fromNeedsAccount(single, single[2]))
    }

    /** A From label without its bidi isolates (#1449), to compare with plain text. */
    private fun plain(label: String): String = withoutBidiControls(label)

    // A forward's files as chips (#1349).

    private fun forwardedFile(
        position: Int,
        name: String,
        size: Long = 10,
    ) = ForwardedFile(position.toUInt(), name, "application/pdf", size.toULong())

    private val twoFiles = listOf(forwardedFile(0, "plan.pdf"), forwardedFile(1, "map.pdf"))

    private fun forwarding(core: FakeCore): ComposeViewModel {
        core.forwardOf = 42
        return viewModel(core).apply {
            start(1, ReplyRequest(42, ReplyKind.FORWARD, "Forwarded message:"))
        }
    }

    @Test
    fun aForwardShowsItsFilesAndARemovedOneStaysBehind() {
        val core = FakeCore().apply { forwarded = { twoFiles } }
        val vm = forwarding(core)
        assertEquals(
            listOf("plan.pdf", "map.pdf"),
            vm.state.value.keptForwarded
                .map { it.filename },
        )
        vm.removeForwarded(0u)
        vm.removeForwarded(0u)
        assertEquals(
            listOf("map.pdf"),
            vm.state.value.keptForwarded
                .map { it.filename },
        )
        assertEquals(listOf(0u), vm.state.value.forwardExcluded)
        vm.send()
        assertEquals(42L, core.sent?.forwardAttachmentsOf)
        assertEquals(listOf(0u), core.sent?.forwardExcluded)
    }

    @Test
    fun aForwardWhoseFilesArentKnownKeepsTheLine() {
        // Its body isn't downloaded: no chips, and the screen says the files will be included.
        val vm = forwarding(FakeCore())
        assertEquals(42L, vm.state.value.forwardAttachmentsOf)
        assertNull(vm.state.value.forwardedFiles)
        assertTrue(
            vm.state.value.keptForwarded
                .isEmpty(),
        )
    }

    @Test
    fun aFileAttachedAgainIsListedOnceAndComesBackWhenRemoved() {
        // The core hides a forwarded file the user attached again; removing their copy lists it again, so it never
        // goes out unseen.
        val mine = file("plan.pdf", 10)
        val core =
            FakeCore().apply {
                forwarded = { own ->
                    twoFiles.filter { f ->
                        own.none { it.filename == f.filename }
                    }
                }
            }
        val vm = forwarding(core)
        vm.addAttachments(picked(mine))
        assertEquals(
            listOf("map.pdf"),
            vm.state.value.keptForwarded
                .map { it.filename },
        )
        vm.removeAttachment(0)
        assertEquals(
            listOf("plan.pdf", "map.pdf"),
            vm.state.value.keptForwarded
                .map { it.filename },
        )
        assertEquals(listOf(emptyList(), listOf("plan.pdf"), emptyList()), core.forwardedReads)
    }

    /**
     * #1349 review: a re-read that fails after the user's own files changed never keeps the list read for the old
     * ones, which hid a file that now goes out: the files are unknown, and the screen says they'll be included.
     */
    @Test
    fun aFailedReadAfterTheOwnFilesChangedNeverKeepsTheOldList() {
        val mine = file("plan.pdf", 10)
        var fails = false
        val core =
            FakeCore().apply {
                forwarded = { own ->
                    if (fails) throw IllegalStateException("database is locked")
                    twoFiles.filter { f -> own.none { it.filename == f.filename } }
                }
            }
        val vm = forwarding(core)
        vm.addAttachments(picked(mine))
        assertEquals(
            listOf("map.pdf"),
            vm.state.value.keptForwarded
                .map { it.filename },
        )
        fails = true
        vm.removeAttachment(0)
        assertNull("unknown, not the list that hid plan.pdf", vm.state.value.forwardedFiles)
    }

    @Test
    fun aSavedForwardKeepsTheFilesTheUserRemoved() {
        val core = FakeCore().apply { forwarded = { twoFiles } }
        core.drafts[50] =
            ComposeDraft(
                1,
                listOf("bob@example.net"),
                emptyList(),
                emptyList(),
                "Fwd: Plans",
                "Body",
                priority = Priority.NORMAL,
                forwardAttachmentsOf = 42,
                forwardExcluded = listOf(1u),
            )
        val vm = viewModel(core)
        vm.start(1, draft = DraftRequest(draftId = 50))
        assertEquals(
            listOf("plan.pdf"),
            vm.state.value.keptForwarded
                .map { it.filename },
        )
        vm.removeForwarded(0u)
        assertTrue(
            vm.state.value.keptForwarded
                .isEmpty(),
        )
        vm.requestClose()
        assertEquals(listOf(0u, 1u), core.drafts[50]?.forwardExcluded)
    }

    @Test
    fun theSizeWarningCountsTheForwardedFilesThatGo() {
        val core = FakeCore().apply { forwarded = { listOf(forwardedFile(0, "video.mp4", 26L * MB)) } }
        val vm = forwarding(core)
        assertTrue(vm.state.value.attachmentsTooLarge)
        vm.removeForwarded(0u)
        assertFalse(vm.state.value.attachmentsTooLarge)
    }
}

private const val MB = 1_000_000
