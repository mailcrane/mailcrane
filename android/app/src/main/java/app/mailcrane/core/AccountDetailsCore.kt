package app.mailcrane.core

import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** How an account connects, for its settings page (#775). An interface so view models can be tested with a fake. */
interface AccountDetailsCore {
    /**
     * The account's protocol, servers, login name and sign-in kind, or null when it doesn't exist. Never a
     * secret. @throws SyncFailure
     */
    suspend fun accountDetails(accountId: Long): AccountDetails?

    /**
     * How many of the account's Outbox messages haven't gone yet (queued, being sent or failed), which removing
     * the account deletes with it (#1462). A message the mail server already holds for later isn't counted: it
     * goes anyway. @throws OutboxFailure
     */
    suspend fun unsentCount(accountId: Long): Int
}

/** Calls the core through the generated UniFFI bindings. [dbPath] is the app's database file. */
class UniffiAccountDetailsCore(
    private val dbPath: String,
    private val io: CoroutineDispatcher = Dispatchers.IO,
) : AccountDetailsCore {
    override suspend fun accountDetails(accountId: Long): AccountDetails? =
        withContext(io) { accountDetails(dbPath, accountId) }

    override suspend fun unsentCount(accountId: Long): Int =
        withContext(io) { listOutbox(dbPath, accountId).count { it.state in UNSENT } }
}

/** The Outbox states whose message is lost with its account (#1462). */
private val UNSENT = setOf(OutboxEntryState.QUEUED, OutboxEntryState.SENDING, OutboxEntryState.FAILED)
