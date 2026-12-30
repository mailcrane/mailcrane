package app.mailcrane.core

/** What an Undo of a block did: [moves] for the messages, and whether some sender is [stillBlocked] as it failed. */
data class BlockUndone(
    val moves: BulkUndo,
    val stillBlocked: Boolean = false,
)

/**
 * The Undo of [applied] from its two steps. The moves first, as their hold is running out: when [undoMoves] fails,
 * nothing was undone and it throws. Then every sender is tried, also after one that fails.
 */
internal inline fun undoBlockSteps(
    applied: BlockApplied,
    undoMoves: (List<Long>) -> BulkUndo,
    unblock: (BlockedEntry) -> Unit,
): BlockUndone {
    val moves =
        try {
            undoMoves(applied.messageIds)
        } catch (_: ActionFailure) {
            throw BlockFailure.Storage()
        }
    var stillBlocked = false
    for (entry in applied.added) {
        try {
            unblock(entry)
        } catch (_: BlockFailure) {
            stillBlocked = true
        }
    }
    return BlockUndone(moves, stillBlocked)
}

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
     * Undo of [blockSenders]: puts back the messages whose move hasn't reached the server, and unblocks what it added.
     * @throws BlockFailure when nothing was undone
     */
    suspend fun undoBlock(applied: BlockApplied): BlockUndone = throw BlockFailure.Storage()

    /** Undo of an unblock in Settings: account [accountId] blocks [entry] again, as its newest. @throws BlockFailure */
    suspend fun blockAgain(
        accountId: Long,
        entry: BlockedSenderInfo,
    ): Unit = throw BlockFailure.Storage()
}
