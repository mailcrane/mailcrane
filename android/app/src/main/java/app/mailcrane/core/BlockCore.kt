package app.mailcrane.core

/**
 * Blocking the senders of chosen messages through the core (#3025). [MailboxCore] and [MessageCore] both offer it, so
 * the list and the reader block the same way. Every call runs off the main thread. A fake without them offers nothing
 * to block.
 */
interface BlockCore {
    /**
     * The senders of [selection]'s messages, each once per account, with the domain that can be blocked too; empty
     * when there is nothing to offer, or more than the core offers at once (20). @throws BlockFailure
     */
    suspend fun blockCandidates(selection: BulkSelection): List<BlockCandidate> = emptyList()

    /**
     * Blocks every one of [choices] and moves their messages to Trash, or changes nothing. The core holds the moves
     * for [UNDO_HOLD_MS], so [undoBlock] can still take them back. @throws BlockFailure
     */
    suspend fun blockSenders(choices: List<BlockChoice>): BlockApplied = throw BlockFailure.Storage()

    /**
     * Undo of [blockSenders]: unblocks what it added, and puts back the messages whose move hasn't reached the server.
     * @throws BlockFailure
     */
    suspend fun undoBlock(applied: BlockApplied): BulkUndo = throw BlockFailure.Storage()

    /** Undo of an unblock in Settings: account [accountId] blocks [entry] again, as its newest. @throws BlockFailure */
    suspend fun blockAgain(
        accountId: Long,
        entry: BlockedSenderInfo,
    ): Unit = throw BlockFailure.Storage()
}
