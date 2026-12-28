package app.mailcrane.core

import app.mailcrane.work.OutboxSender
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * Writing and sending mail through the core. An interface so view models can be tested with a fake.
 * Address checks and message building all happen in the core.
 */
interface ComposeCore {
    /** The accounts the user can send from, oldest first. */
    suspend fun listAccounts(): List<AccountSummary>

    /** Past correspondents matching [prefix], best first (M2-08). Empty if the database fails. */
    suspend fun suggestContacts(
        accountId: Long?,
        prefix: String,
        limit: Int,
    ): List<ContactSuggestion> = emptyList()

    /**
     * Splits typed recipient text into chips. Without [whole], text after the last comma or semicolon
     * comes back in [RecipientInput.rest] because the user is still typing it.
     */
    fun parseRecipients(
        text: String,
        whole: Boolean,
    ): RecipientInput

    /**
     * A reply, reply-all or forward of [messageId], prefilled by the core (recipients, `Re:`/`Fwd:`
     * subject, quoted text under [quoteHeader], thread headers).
     *
     * @throws ReplyFailure when the message or its body isn't available.
     */
    suspend fun prepareReply(
        messageId: Long,
        kind: ReplyKind,
        quoteHeader: String,
    ): ComposeDraft

    /** The account's signature for a new draft: its text when turned on and not empty, else null. */
    suspend fun signatureFor(accountId: Long): String?

    /**
     * The files a forward of [messageId] carries along (#1349), for chips. One with the same bytes as a file in
     * [own] goes once, as the user's, so it isn't listed. Null while the original's body isn't downloaded (or
     * doesn't read); empty when the original is gone. @throws SendFailure when the database can't be read.
     */
    suspend fun forwardAttachments(
        messageId: Long,
        own: List<ComposeAttachment>,
    ): List<ForwardedFile>? = null

    /**
     * Whether to ask "Forgot the attachment?" before sending [draft] (#3019): its subject or its own text (not a
     * quote, signature or forwarded message) mentions a file and it carries none. False when that can't be told.
     */
    suspend fun forgotAttachment(draft: ComposeDraft): Boolean = false

    /**
     * [accountId]'s own domains for Compose's outside note (#3020), as Settings shows them; empty when the note is
     * off for the account or it has none (a free-mail address by default). @throws SettingsFailure when unreadable.
     */
    suspend fun outsideNoteDomains(accountId: Long): List<String> = emptyList()

    /** The [to] and [cc] entries outside [ownDomains] (#3020), each once, in order; Bcc is never checked. */
    fun outsideRecipients(
        ownDomains: List<String>,
        to: List<String>,
        cc: List<String>,
    ): List<String> = emptyList()

    /**
     * How many people a Reply all to [messageId] reaches when that is at or above its account's threshold (#3020),
     * so the app asks first; null when it doesn't ask or that can't be read.
     */
    suspend fun replyAllToConfirm(messageId: Long): Int? = null

    /**
     * A JMAP account's identities as the last sync stored them, in the server's order (#1661, RFC 8621 §6); empty
     * for an IMAP account or one not synced yet. @throws SyncFailure when the database can't be read.
     */
    suspend fun listIdentities(accountId: Long): List<IdentitySummary> = emptyList()

    /** The identity a new message from [accountId] starts with; null sends from the account's address (#1661). */
    suspend fun defaultIdentity(accountId: Long): ComposeIdentity? = null

    /** Adds [signature] to [body] where [kind] of draft needs it; null or empty adds nothing. */
    fun applySignature(
        body: String,
        signature: String?,
        kind: DraftKind,
    ): String

    /** Swaps an unedited [old] signature in [body] for [new]; an edited one is left alone. */
    fun swapSignature(
        body: String,
        old: String?,
        new: String?,
        quoteHeader: String?,
        kind: DraftKind?,
    ): String

    /** Saves [draft] locally (new when [draftId] is null); returns its id. Uploads happen later. */
    suspend fun saveDraft(
        draftId: Long?,
        draft: ComposeDraft,
    ): Long

    /**
     * Sends [accountId]'s saved drafts to its Drafts folder soon, rather than at the next sync that sends local
     * changes (#1471): compose calls it when it closes with a draft. Returns at once.
     */
    fun uploadDraftsSoon(accountId: Long) {}

    /** The saved draft. @throws DraftFailure */
    suspend fun getDraft(draftId: Long): ComposeDraft

    /** Opens a message from the Drafts folder as a draft (downloading it if needed); returns the draft id. */
    suspend fun openDraft(messageId: Long): Long

    /** Deletes the draft here and, through the action queue, on the server. */
    suspend fun deleteDraft(draftId: Long)

    /** The account's drafts, most recently changed first. */
    suspend fun listDrafts(accountId: Long): List<DraftSummary>

    /** The account's unsent messages. */
    suspend fun listOutbox(accountId: Long): List<OutboxEntry>

    /**
     * Queues a failed message again. One already queued, being sent or sent is left as it is,
     * and that counts as success (#1360). @throws OutboxFailure
     */
    suspend fun retryOutbox(outboxId: Long)

    /** Send now (#1307): sends a queued message waiting for its next try now. @throws OutboxFailure */
    suspend fun sendOutboxNow(outboxId: Long)

    /**
     * Removes a message from the outbox (not one being sent). The core holds it for [undoDeleteOutbox] for a short
     * while, and nothing sends it (#1364). @throws OutboxFailure
     */
    suspend fun deleteOutbox(outboxId: Long)

    /**
     * Undo for [deleteOutbox] (#1364): puts the message back as it was. [sendAt] is its scheduled time, if any, so
     * it still goes out then. False when it is too late; nothing changed then. @throws OutboxFailure
     */
    suspend fun undoDeleteOutbox(
        outboxId: Long,
        sendAt: Long?,
    ): Boolean = false

    /** Makes an outbox message a draft again; returns the draft id. @throws OutboxFailure */
    suspend fun editOutbox(outboxId: Long): Long

    /**
     * Undo send: queues [draft] to go out after [delaySeconds]; returns its outbox id. [draftId] is the saved draft
     * it's sent from, if any: Undo restores that same draft, so its server copy is replaced, not doubled (#1042).
     * @throws SendFailure
     */
    suspend fun enqueueWithDelay(
        draft: ComposeDraft,
        delaySeconds: Int,
        draftId: Long? = null,
    ): Long

    /**
     * Undo send: takes the message out of the outbox and saves it as a draft in one transaction (#1151), or says
     * it had already started sending. @throws OutboxFailure if that failed; then nothing changed and it will be sent.
     */
    suspend fun undoSend(outboxId: Long): UndoSendOutcome

    /**
     * Scheduled send: queues [draft] to go out at [sendAt] (Unix seconds); returns its outbox id.
     * @throws SendFailure
     */
    suspend fun scheduleMessage(
        draft: ComposeDraft,
        sendAt: Long,
    ): Long

    /** Moves a scheduled message that hasn't gone out. @throws OutboxFailure */
    suspend fun rescheduleOutbox(
        outboxId: Long,
        sendAt: Long,
    )

    /**
     * Sends [draft] now.
     *
     * @throws SendFailure when nothing was sent.
     */
    suspend fun send(draft: ComposeDraft): SendResult

    /**
     * The Autocrypt recommendation (#529) for a message from [accountId] to [recipients] (their addresses), with
     * [replyToEncrypted] when it replies to an encrypted message; null with none. One that can't be read throws, so
     * compose doesn't take it as advice (#529 review).
     */
    suspend fun encryptionRecommendation(
        accountId: Long,
        recipients: List<String>,
        replyToEncrypted: Boolean,
    ): AutocryptRecommendation? = null
}

/** Calls the core through the generated UniFFI bindings. [dbPath] is the app's database file. */
class UniffiComposeCore(
    private val dbPath: String,
    private val outbox: OutboxSender? = null,
    /** Starts the account's upload of local changes, drafts included (#1471). */
    private val pushLocalChanges: (Long) -> Unit = {},
    private val io: CoroutineDispatcher = Dispatchers.IO,
) : ComposeCore {
    override suspend fun listAccounts(): List<AccountSummary> = withContext(io) { listAccounts(dbPath) }

    override suspend fun encryptionRecommendation(
        accountId: Long,
        recipients: List<String>,
        replyToEncrypted: Boolean,
    ): AutocryptRecommendation? =
        withContext(io) {
            autocryptRecommendation(dbPath, accountId, recipients.map(::wellFormedUtf16), replyToEncrypted)
        }

    override suspend fun suggestContacts(
        accountId: Long?,
        prefix: String,
        limit: Int,
    ): List<ContactSuggestion> =
        withContext(io) {
            try {
                suggestContacts(dbPath, accountId, wellFormedUtf16(prefix), limit.coerceAtLeast(0).toUInt())
            } catch (_: ContactsFailure) {
                // Suggestions only (#792): none is right, typing the address still works.
                emptyList()
            }
        }

    override fun parseRecipients(
        text: String,
        whole: Boolean,
    ): RecipientInput = app.mailcrane.core.parseRecipients(wellFormedUtf16(text), whole)

    override suspend fun prepareReply(
        messageId: Long,
        kind: ReplyKind,
        quoteHeader: String,
    ): ComposeDraft = withContext(io) { app.mailcrane.core.prepareReply(dbPath, messageId, kind, quoteHeader) }

    override suspend fun signatureFor(accountId: Long): String? =
        withContext(io) { signatureForDraft(dbPath, accountId) }

    override suspend fun forwardAttachments(
        messageId: Long,
        own: List<ComposeAttachment>,
    ): List<ForwardedFile>? = withContext(io) { app.mailcrane.core.forwardAttachments(dbPath, messageId, own) }

    override suspend fun forgotAttachment(draft: ComposeDraft): Boolean =
        withContext(io) { composeForgotAttachment(dbPath, draft) }

    override suspend fun outsideNoteDomains(accountId: Long): List<String> =
        withContext(io) { getRecipientChecks(dbPath, accountId).takeIf { it.outsideNote }?.ownDomains.orEmpty() }

    override fun outsideRecipients(
        ownDomains: List<String>,
        to: List<String>,
        cc: List<String>,
    ): List<String> = composeOutsideRecipients(ownDomains, to.map(::wellFormedUtf16), cc.map(::wellFormedUtf16))

    override suspend fun replyAllToConfirm(messageId: Long): Int? =
        withContext(io) {
            app.mailcrane.core
                .replyAllToConfirm(dbPath, messageId)
                ?.toInt()
        }

    override suspend fun listIdentities(accountId: Long): List<IdentitySummary> =
        withContext(io) { app.mailcrane.core.listIdentities(dbPath, accountId) }

    override suspend fun defaultIdentity(accountId: Long): ComposeIdentity? =
        withContext(io) { app.mailcrane.core.defaultIdentity(dbPath, accountId) }

    override fun applySignature(
        body: String,
        signature: String?,
        kind: DraftKind,
    ): String = app.mailcrane.core.applySignature(wellFormedUtf16(body), signature?.let(::wellFormedUtf16), kind)

    override fun swapSignature(
        body: String,
        old: String?,
        new: String?,
        quoteHeader: String?,
        kind: DraftKind?,
    ): String {
        val clean = wellFormedUtf16(body)
        val swapped =
            app.mailcrane.core.swapSignature(
                clean,
                old?.let(::wellFormedUtf16),
                new?.let(::wellFormedUtf16),
                quoteHeader?.let(::wellFormedUtf16),
                kind,
            )
        // Nothing swapped stays the very body passed in: compose compares them to tell a kept signature (#2571).
        return if (swapped == clean) body else swapped
    }

    override suspend fun saveDraft(
        draftId: Long?,
        draft: ComposeDraft,
    ): Long = withContext(io) { app.mailcrane.core.saveDraft(dbPath, draftId, draft.wellFormed()) }

    override fun uploadDraftsSoon(accountId: Long) = pushLocalChanges(accountId)

    override suspend fun getDraft(draftId: Long): ComposeDraft =
        withContext(io) { app.mailcrane.core.getDraft(dbPath, draftId) }

    override suspend fun openDraft(messageId: Long): Long =
        withContext(io) {
            try {
                app.mailcrane.core.openDraft(dbPath, messageId)
            } catch (_: DraftFailure.BodyNotDownloaded) {
                // Download it once, then open it.
                bodies.fetchBody(messageId)
                app.mailcrane.core.openDraft(dbPath, messageId)
            }
        }

    override suspend fun deleteDraft(draftId: Long) =
        withContext(io) { app.mailcrane.core.deleteDraft(dbPath, draftId) }

    override suspend fun listDrafts(accountId: Long): List<DraftSummary> =
        withContext(io) { app.mailcrane.core.listDrafts(dbPath, accountId) }

    // Only for downloading a draft's body before opening it; events aren't needed here.
    private val bodies by lazy {
        SyncEngine(
            dbPath,
            object : CoreEventListener {
                override fun onEvent(event: CoreEvent) = Unit
            },
        )
    }

    /** Through the outbox: sent at once if possible, otherwise queued and retried in the background. */
    override suspend fun send(draft: ComposeDraft): SendResult {
        val result = sendViaOutbox(dbPath, draft.wellFormed())
        // Queued: keep trying. Sent: the sender also saves the copy to the Sent folder.
        outbox?.kick(draft.accountId)
        return result
    }

    override suspend fun enqueueWithDelay(
        draft: ComposeDraft,
        delaySeconds: Int,
        draftId: Long?,
    ): Long {
        val delay = delaySeconds.coerceAtLeast(0).toUInt()
        val id = withContext(io) { app.mailcrane.core.enqueueWithDelay(dbPath, draft.wellFormed(), delay, draftId) }
        // The sender waits until the delay is over, then sends (and keeps going if the app closes).
        outbox?.kick(draft.accountId)
        return id
    }

    override suspend fun undoSend(outboxId: Long): UndoSendOutcome =
        withContext(io) { app.mailcrane.core.undoSend(dbPath, outboxId) }

    override suspend fun scheduleMessage(
        draft: ComposeDraft,
        sendAt: Long,
    ): Long {
        val id = withContext(io) { app.mailcrane.core.scheduleMessage(dbPath, draft.wellFormed(), sendAt) }
        // Lets the server take it now if it can; the job at the time is the device's fallback.
        outbox?.kick(draft.accountId)
        outbox?.sendAt(sendAt)
        return id
    }

    override suspend fun rescheduleOutbox(
        outboxId: Long,
        sendAt: Long,
    ) {
        withContext(io) { app.mailcrane.core.rescheduleOutbox(dbPath, outboxId, sendAt) }
        outbox?.kickAll()
        outbox?.sendAt(sendAt)
    }

    override suspend fun listOutbox(accountId: Long): List<OutboxEntry> =
        withContext(io) { app.mailcrane.core.listOutbox(dbPath, accountId) }

    override suspend fun retryOutbox(outboxId: Long) {
        withContext(io) { app.mailcrane.core.retryOutbox(dbPath, outboxId) }
        outbox?.kickAll()
    }

    override suspend fun sendOutboxNow(outboxId: Long) {
        try {
            withContext(io) { app.mailcrane.core.sendOutboxNow(dbPath, outboxId) }
        } finally {
            // Also when it's NotFound because its next try came due meanwhile: it should go now all the same.
            outbox?.kickAll()
        }
    }

    override suspend fun deleteOutbox(outboxId: Long) =
        withContext(io) { app.mailcrane.core.deleteOutbox(dbPath, outboxId) }

    override suspend fun undoDeleteOutbox(
        outboxId: Long,
        sendAt: Long?,
    ): Boolean {
        val restored = withContext(io) { app.mailcrane.core.undoDeleteOutbox(dbPath, outboxId) }
        if (restored) {
            // Due by now, it goes soon; a scheduled one still goes at its time.
            outbox?.kickAll()
            sendAt?.let { outbox?.sendAt(it) }
        }
        return restored
    }

    override suspend fun editOutbox(outboxId: Long): Long =
        withContext(io) { app.mailcrane.core.editOutbox(dbPath, outboxId) }
}
