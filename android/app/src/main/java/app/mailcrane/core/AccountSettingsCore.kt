package app.mailcrane.core

import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** Per-account settings kept by the core. An interface so view models can be tested with a fake. */
interface AccountSettingsCore {
    /** @throws SettingsFailure when the account doesn't exist or the database fails. */
    suspend fun getSignature(accountId: Long): AccountSignature

    /** @throws SettingsFailure, for example [SettingsFailure.TooLong]. */
    suspend fun setSignature(
        accountId: Long,
        signature: AccountSignature,
    )

    /** "Save sent messages to the Sent folder". @throws SettingsFailure */
    suspend fun getSaveSent(accountId: Long): SaveSentSetting

    /** @throws SettingsFailure */
    suspend fun setSaveSent(
        accountId: Long,
        setting: SaveSentSetting,
    )

    /** "Read receipts" (#264): Ask or Never. A fake without it fails, so its row is left out. @throws SettingsFailure */
    suspend fun getReadReceiptPolicy(accountId: Long): ReceiptPolicy = throw SettingsFailure.Storage()

    /** @throws SettingsFailure */
    suspend fun setReadReceiptPolicy(
        accountId: Long,
        policy: ReceiptPolicy,
    ): Unit = throw SettingsFailure.Storage()

    /** The marker colour the user chose (0–7), or null when automatic (M4-20). @throws SettingsFailure */
    suspend fun getAccountColor(accountId: Long): Int?

    /** Chooses the marker colour (0–7), or null for automatic. @throws SettingsFailure */
    suspend fun setAccountColor(
        accountId: Long,
        color: Int?,
    )

    /** The colour the account gets when none is chosen. */
    fun automaticAccountColor(accountId: Long): Int

    /** The provider's authentication server name the user set (M5-08), or null. @throws SettingsFailure */
    suspend fun getProviderAuthservId(accountId: Long): String?

    /**
     * Saves the provider's authentication server name as typed; empty clears it. Returns the value
     * saved, as the core cleaned it. @throws SettingsFailure, for example [SettingsFailure.InvalidAuthservId].
     */
    suspend fun setProviderAuthservId(
        accountId: Long,
        value: String,
    ): String?

    /**
     * Changes the sender name, the name in From (#1284): trimmed, and empty sends from the address alone. Returns
     * the name as saved. Mail already in the Outbox keeps the name it was built with.
     * @throws SettingsFailure, for example [SettingsFailure.InvalidName] or [SettingsFailure.NameTooLong].
     */
    suspend fun setDisplayName(
        accountId: Long,
        name: String,
    ): String

    /** The senders whose images always load for the account (#555), oldest first. @throws TrustedImagesFailure */
    suspend fun listTrustedImageSenders(accountId: Long): List<TrustedImageSender> = emptyList()

    /** Asks before loading images from this sender again (#555). @throws TrustedImagesFailure */
    suspend fun untrustImageSender(
        accountId: Long,
        kind: TrustKind,
        value: String,
    ): Unit = throw TrustedImagesFailure.Storage()

    /**
     * Trusts [value] again for account [accountId] (#2024): only Undo of a removal calls it, with the entry the list
     * just showed. Trusting an entry that is already there does nothing. @throws TrustedImagesFailure
     */
    suspend fun trustImageSender(
        accountId: Long,
        kind: TrustKind,
        value: String,
    ): Unit = throw TrustedImagesFailure.Storage()

    /** The senders account [accountId] blocks (#3025), oldest first. @throws BlockFailure */
    suspend fun listBlockedSenders(accountId: Long): List<BlockedSenderInfo> = emptyList()

    /** Stops blocking [value] for account [accountId] (#3025); one already gone is no failure. @throws BlockFailure */
    suspend fun unblockSender(
        accountId: Long,
        kind: BlockedSenderKind,
        value: String,
    ): Unit = throw BlockFailure.Storage()

    /** The outside-recipient note and Reply all settings (#3020). A fake without them fails, so their row is left out. */
    suspend fun getRecipientChecks(accountId: Long): RecipientCheckSettings = throw SettingsFailure.Storage()

    /** [input] as a domain the own-domain list would keep (#3020), or null when it isn't one. */
    fun cleanOwnDomain(input: String): String? = null

    /**
     * Saves the account's own domains (#3020); null goes back to the default from its address. Returns them as saved.
     * @throws SettingsFailure, for example [SettingsFailure.InvalidDomain] or [SettingsFailure.TooManyDomains].
     */
    suspend fun setOwnDomains(
        accountId: Long,
        domains: List<String>?,
    ): RecipientCheckSettings = throw SettingsFailure.Storage()

    /** Turns Compose's outside-recipient note on or off (#3020). @throws SettingsFailure */
    suspend fun setOutsideNote(
        accountId: Long,
        on: Boolean,
    ): Unit = throw SettingsFailure.Storage()

    /** How many people a Reply all reaches before the app asks (#3020); 0 never asks. @throws SettingsFailure */
    suspend fun setReplyAllThreshold(
        accountId: Long,
        threshold: Int,
    ): Unit = throw SettingsFailure.Storage()
}

/** Calls the core through the generated UniFFI bindings. [dbPath] is the app's database file. */
class UniffiAccountSettingsCore(
    private val dbPath: String,
    private val io: CoroutineDispatcher = Dispatchers.IO,
) : AccountSettingsCore {
    override suspend fun getSignature(accountId: Long): AccountSignature =
        withContext(io) { getSignature(dbPath, accountId) }

    override suspend fun setSignature(
        accountId: Long,
        signature: AccountSignature,
    ) = withContext(io) { setSignature(dbPath, accountId, signature.copy(text = wellFormedUtf16(signature.text))) }

    override suspend fun getSaveSent(accountId: Long): SaveSentSetting =
        withContext(io) { getSaveSent(dbPath, accountId) }

    override suspend fun setSaveSent(
        accountId: Long,
        setting: SaveSentSetting,
    ) = withContext(io) { setSaveSent(dbPath, accountId, setting) }

    override suspend fun getReadReceiptPolicy(accountId: Long): ReceiptPolicy =
        withContext(io) { getReadReceiptPolicy(dbPath, accountId) }

    override suspend fun setReadReceiptPolicy(
        accountId: Long,
        policy: ReceiptPolicy,
    ) = withContext(io) { setReadReceiptPolicy(dbPath, accountId, policy) }

    override suspend fun getAccountColor(accountId: Long): Int? =
        withContext(io) { getAccountColor(dbPath, accountId)?.toInt() }

    override suspend fun setAccountColor(
        accountId: Long,
        color: Int?,
    ) = withContext(io) {
        // A negative index would wrap to a huge unsigned one, which the core refuses.
        setAccountColor(dbPath, accountId, color?.toUInt())
    }

    override fun automaticAccountColor(accountId: Long): Int = accountColor(accountId).toInt()

    override suspend fun getProviderAuthservId(accountId: Long): String? =
        withContext(io) { getProviderAuthservId(dbPath, accountId) }

    override suspend fun setProviderAuthservId(
        accountId: Long,
        value: String,
    ): String? = withContext(io) { setProviderAuthservId(dbPath, accountId, wellFormedUtf16(value)) }

    override suspend fun setDisplayName(
        accountId: Long,
        name: String,
    ): String = withContext(io) { setAccountDisplayName(dbPath, accountId, wellFormedUtf16(name)) }

    override suspend fun listTrustedImageSenders(accountId: Long): List<TrustedImageSender> =
        withContext(io) { listTrustedImageSenders(dbPath, accountId) }

    override suspend fun untrustImageSender(
        accountId: Long,
        kind: TrustKind,
        value: String,
    ) = withContext(io) { untrustImageSender(dbPath, accountId, kind, value) }

    override suspend fun trustImageSender(
        accountId: Long,
        kind: TrustKind,
        value: String,
    ) = withContext(io) { trustImageSender(dbPath, accountId, kind, value) }

    override suspend fun listBlockedSenders(accountId: Long): List<BlockedSenderInfo> =
        withContext(io) { listBlockedSenders(dbPath, accountId) }

    override suspend fun unblockSender(
        accountId: Long,
        kind: BlockedSenderKind,
        value: String,
    ) {
        withContext(io) { unblockSender(dbPath, accountId, kind, value) }
    }

    override suspend fun getRecipientChecks(accountId: Long): RecipientCheckSettings =
        withContext(io) { getRecipientChecks(dbPath, accountId) }

    override fun cleanOwnDomain(input: String): String? = app.mailcrane.core.cleanOwnDomain(wellFormedUtf16(input))

    override suspend fun setOwnDomains(
        accountId: Long,
        domains: List<String>?,
    ): RecipientCheckSettings = withContext(io) { setOwnDomains(dbPath, accountId, domains?.map(::wellFormedUtf16)) }

    override suspend fun setOutsideNote(
        accountId: Long,
        on: Boolean,
    ) = withContext(io) { setOutsideNote(dbPath, accountId, on) }

    override suspend fun setReplyAllThreshold(
        accountId: Long,
        threshold: Int,
    ) = withContext(io) { setReplyAllThreshold(dbPath, accountId, threshold.coerceAtLeast(0).toUInt()) }
}
