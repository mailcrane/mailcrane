package app.mailcrane.core

import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** Rules kept by the core (M4-09), some of which may run on the mail server (M4-23). An interface so view models can be tested with a fake. */
interface RulesCore {
    /** Every rule, in the order they run. @throws RulesFailure */
    suspend fun listRules(): List<RuleInfo>

    /** Saves a rule (a new one when [id] is null) and returns its id. @throws RulesFailure */
    suspend fun saveRule(
        id: Long?,
        rule: RuleInput,
    ): Long

    /** @throws RulesFailure */
    suspend fun deleteRule(id: Long)

    /** @throws RulesFailure */
    suspend fun setRuleEnabled(
        id: Long,
        enabled: Boolean,
    )

    /** Moves a rule to [index] (0 runs first). @throws RulesFailure */
    suspend fun moveRule(
        id: Long,
        index: Int,
    )

    /** Where each rule runs: on the mail server or on this device (M4-23). @throws RulesFailure */
    suspend fun ruleLocations(): List<RuleLocation> = emptyList()

    /** Accounts whose server runs another filter script, so rules stay here. @throws RulesFailure */
    suspend fun serverRulesNotices(): List<ServerRulesNotice> = emptyList()

    /**
     * The user's explicit choice to run the rules on [accountId]'s server instead of its other
     * filter script; it happens at the next sync. @throws RulesFailure
     */
    suspend fun useServerRules(accountId: Long) {}

    /**
     * Up to [limit] values for a [field] condition, from [accountId]'s stored mail (null: every account's), containing
     * [prefix] (empty: the most used), for the rule editor to offer (#2333). Writes nothing. @throws RulesFailure
     */
    suspend fun suggestRuleValues(
        accountId: Long?,
        field: RuleField,
        prefix: String,
        limit: Int,
    ): List<RuleValueSuggestion> = emptyList()

    /**
     * What an unsaved [rule]'s conditions match now in [folderId], with up to [limit] sample rows, newest first
     * (#2333). Writes nothing. @throws RulesFailure (`Invalid` for a condition with no text)
     */
    suspend fun previewRule(
        rule: RuleInput,
        folderId: Long,
        limit: Int,
    ): RulePreview = RulePreview(0u, emptyList())

    /**
     * What a rule made from message [messageId] starts with, of whatever account the message belongs to (#2334);
     * null when the message is gone. Writes nothing. @throws RulesFailure
     */
    suspend fun rulePrefillForMessage(messageId: Long): RulePrefill? = null
}

/** Calls the core through the generated UniFFI bindings. [dbPath] is the app's database file. */
class UniffiRulesCore(
    private val dbPath: String,
    private val io: CoroutineDispatcher = Dispatchers.IO,
) : RulesCore {
    override suspend fun listRules(): List<RuleInfo> = withContext(io) { listRules(dbPath) }

    override suspend fun saveRule(
        id: Long?,
        rule: RuleInput,
    ): Long = withContext(io) { saveRule(dbPath, id, rule.wellFormed()) }

    override suspend fun deleteRule(id: Long) = withContext(io) { deleteRule(dbPath, id) }

    override suspend fun setRuleEnabled(
        id: Long,
        enabled: Boolean,
    ) = withContext(io) { setRuleEnabled(dbPath, id, enabled) }

    override suspend fun moveRule(
        id: Long,
        index: Int,
    ) = withContext(io) { moveRule(dbPath, id, index.coerceAtLeast(0).toUInt()) }

    override suspend fun ruleLocations(): List<RuleLocation> = withContext(io) { ruleLocations(dbPath) }

    override suspend fun serverRulesNotices(): List<ServerRulesNotice> = withContext(io) { serverRulesNotices(dbPath) }

    override suspend fun useServerRules(accountId: Long) = withContext(io) { useServerRules(dbPath, accountId) }

    override suspend fun suggestRuleValues(
        accountId: Long?,
        field: RuleField,
        prefix: String,
        limit: Int,
    ): List<RuleValueSuggestion> =
        withContext(io) {
            suggestRuleValues(dbPath, accountId, field, wellFormedUtf16(prefix), limit.coerceAtLeast(0).toUInt())
        }

    override suspend fun previewRule(
        rule: RuleInput,
        folderId: Long,
        limit: Int,
    ): RulePreview =
        withContext(io) { previewRule(dbPath, rule.wellFormed(), folderId, limit.coerceAtLeast(0).toUInt()) }

    override suspend fun rulePrefillForMessage(messageId: Long): RulePrefill? =
        withContext(io) { rulePrefillForMessage(dbPath, messageId) }
}
