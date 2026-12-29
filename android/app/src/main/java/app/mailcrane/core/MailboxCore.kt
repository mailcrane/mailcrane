package app.mailcrane.core

import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.buffer
import kotlinx.coroutines.flow.callbackFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArraySet

/**
 * Reading and syncing mail through the core. An interface so view models can be tested with a fake.
 * Every call runs off the main thread. Sync calls throw [SyncFailure] when they fail.
 */
interface MailboxCore : BlockCore {
    /** Core events (messages or folders changed, sync errors) for as long as the flow is collected. */
    val events: Flow<CoreEvent>

    /** Up to [limit] stored messages of the folder, newest first, after skipping [offset]. */
    suspend fun listMessages(
        folderId: Long,
        offset: Int,
        limit: Int,
    ): List<MessageSummary>

    /** Fetches the newest messages of the folder from the server. */
    suspend fun syncFolder(folderId: Long)

    /**
     * [syncFolder] for a refresh nobody waits for (the folder worker, the sign-in's catch-up): it never gives up
     * on a busy account with a Timeout the user didn't ask for (#2386).
     */
    suspend fun syncFolderInBackground(folderId: Long) = syncFolder(folderId)

    /** Fetches up to [count] messages older than the oldest stored one; returns how many were stored. */
    suspend fun loadOlder(
        folderId: Long,
        count: Int,
    ): Int

    /** Lists and saves the account's folders; returns the inbox's folder id, if it has one. */
    suspend fun refreshFolders(accountId: Long): Long?

    /** [refreshFolders] for a refresh nobody waits for; see [syncFolderInBackground]. */
    suspend fun refreshFoldersInBackground(accountId: Long): Long? = refreshFolders(accountId)

    /** The account's stored folders in display order, with unread counts. */
    suspend fun listFolders(accountId: Long): List<FolderSummary>

    /**
     * Whether the folder is still stored. A sync that found it gone from the server removed it (#1447); a
     * `NOT_FOUND` for a folder still stored is a real failure.
     */
    suspend fun folderExists(folderId: Long): Boolean = true

    /** Whether the drawer offers "Manage folders" (M4-22). */
    suspend fun canManageFolders(accountId: Long): Boolean = false

    /**
     * Writes attachment [partId] of the downloaded message into [destDir], as [MessageCore.saveAttachment]: a
     * conversation's save-as result whose card isn't composed (#1871 review). @throws AttachmentFailure
     */
    suspend fun saveAttachment(
        messageId: Long,
        partId: String,
        destDir: String,
    ): String = throw AttachmentFailure.NotFound()

    /**
     * A swipe action: applied at once and queued like [MessageCore.applyAction]. With [undoable], the core
     * holds the server copy for [UNDO_HOLD_MS], whatever replays meanwhile, so [undoAction] can still take it
     * back (#640).
     * @throws ActionFailure
     */
    suspend fun swipeAction(
        messageId: Long,
        action: MessageAction,
        undoable: Boolean,
    )

    /** Undoes the newest action on the message if it hasn't reached the server; false if too late. */
    suspend fun undoAction(messageId: Long): Boolean

    /**
     * Multi-select (M4-14): applies [action] to everything in [selection], across folders and accounts, all
     * or nothing, as one queued action per folder. With [undoable], the core holds the server copy for
     * [UNDO_HOLD_MS] (not a delete for good), so [undoBulk] can still take it back (#640).
     * @throws ActionFailure
     */
    suspend fun bulkAction(
        selection: BulkSelection,
        action: MessageAction,
        undoable: Boolean,
    ): BulkApplied = BulkApplied(emptyList(), emptyList(), false)

    /** Undo for [bulkAction]: puts back the messages whose action hasn't reached the server. @throws ActionFailure */
    suspend fun undoBulk(messageIds: List<Long>): BulkUndo = BulkUndo(0u, 0u)

    /** Accounts whose "colours are kept on this phone" notice isn't shown yet (#262). @throws ActionFailure */
    suspend fun pendingColourNotices(): List<Long> = emptyList()

    /** That account's notice was shown. @throws ActionFailure */
    suspend fun colourNoticeShown(accountId: Long) {}

    /** How many messages in [selection] a Delete would delete for good (asked before deleting). @throws ActionFailure */
    suspend fun countDeletedForGood(selection: BulkSelection): Int = 0

    /**
     * Searches the stored mail (works offline), newest first: the matches from the [offset]th on, at most [limit]
     * of them (#2135). A page shorter than [limit] is the last; an [offset] past the end gives an empty page.
     */
    suspend fun searchMessages(
        accountId: Long,
        folderId: Long?,
        query: String,
        limit: Int,
        offset: Int = 0,
    ): List<MessageSummary>

    /**
     * Asks the server for matches in the folder: stores the ones never downloaded and returns how many it stored,
     * with every match the server found that is stored now, newest first (#1339). Its `asked` is false when the
     * folder wasn't asked: nothing in the query the server can search, a folder the query leaves out, or a local
     * account. Throws [SyncFailure] offline or when the server refuses.
     */
    suspend fun searchServer(
        folderId: Long,
        query: String,
    ): ServerSearchResult

    /** Whether Search the server can ask anything for [folderId]: an IMAP or JMAP account's folder (#1572). */
    suspend fun canSearchServer(folderId: Long): Boolean = false

    /**
     * How many messages a search for [query] looks at without their text, as their text was never downloaded
     * (#2052): those of account [accountId], or of every account with null, and of folder [folderId] alone when not
     * null. 0 for a query without a word or phrase, and when it can't be read (only a hint).
     */
    suspend fun unsearchedTextCount(
        accountId: Long?,
        query: String,
        folderId: Long? = null,
    ): Int = 0

    /**
     * The part of [unsearchedTextCount] (same arguments, same messages) whose text was dropped for the account's budget
     * (#2890): older mail whose search text isn't kept on this phone (its downloaded body, if any, stays), which no
     * background download brings back. 0 when unknown.
     */
    suspend fun droppedTextCount(
        accountId: Long?,
        query: String,
        folderId: Long? = null,
    ): Int = 0

    /**
     * Whether search may ask the server without a tap now (#2052): an unmetered network, or any network with
     * "Download messages in the background" set to Always.
     */
    suspend fun searchMayAskServer(): Boolean = false

    /**
     * Whether a background download, which also indexes the text of messages never downloaded (#2052), runs now
     * for a folder that holds a message a search for [query] has not looked into (#2144), for [accountId], or for
     * any account with null: a run covers its own folder only, so one for another folder doesn't count.
     * [CoreEvent.BackgroundDownloadEnded] says when one ends.
     */
    suspend fun indexingText(
        accountId: Long?,
        query: String,
    ): Boolean = false

    /**
     * The rows of [messageIds] (server matches for [query] from [searchServer]) as stored now in account [accountId],
     * newest first (#1339): ones a sync removed, or that [query]'s filters no longer keep, are left out, and so are
     * other copies of messages in [shownIds] (the local results; #1339 review). Null when unknown, so the matches
     * shown stay. @throws SyncFailure
     */
    suspend fun searchMatchesNow(
        accountId: Long,
        query: String,
        messageIds: List<Long>,
        shownIds: List<Long>,
    ): List<MessageSummary>? = null

    /**
     * [searchMatchesNow] for every account at once, as search from All inboxes merges each account's server matches
     * (#1573): each row names its account, and the same message in two accounts is listed for each. @throws SyncFailure
     */
    suspend fun searchMatchesNowEveryAccount(
        query: String,
        messageIds: List<Long>,
        shownIds: List<Long>,
    ): List<MessageSummary>? = null

    /**
     * Each account's Inbox, which search from All inboxes asks the server about (#1573), with whether the account
     * is signed out for receiving and so not asked. An account without an Inbox is left out.
     */
    suspend fun searchInboxes(): List<SearchInbox> = emptyList()

    /**
     * Whether [query]'s `in:` and `account:` keep [folderId] (#1573 review): search from All inboxes counts an Inbox
     * the server search didn't ask as searched only when they leave it out. True when it can't tell.
     */
    suspend fun searchServerWouldAsk(
        query: String,
        folderId: Long,
    ): Boolean = true

    /** Searches the stored mail of every account (M4-21); each row names its account. Pages as [searchMessages]. */
    suspend fun searchAllAccounts(
        query: String,
        limit: Int,
        offset: Int = 0,
    ): List<MessageSummary> = emptyList()

    /**
     * The drafts saved on this device that match [query] (#1300): [accountId]'s, or every account's for null. Ones
     * whose server copy is one of [shownIds] (the message results) are left out. `from:` matches the name and address a
     * draft goes out with; `in:` keeps drafts when it names the Drafts folder's role or part of its name (`in:drafts`,
     * `in:Entwürfe`), and `has:attachment` those with files; a query with a filter a draft can't meet (`is:`, `label:`,
     * dates, any other `in:`) finds none. Most recently changed first.
     * @throws SyncFailure
     */
    suspend fun searchDrafts(
        accountId: Long?,
        query: String,
        shownIds: List<Long>,
        limit: Int,
    ): List<DraftSearchResult> = emptyList()

    /** The filters [query] uses, for the search chips (M4-21). Pure and quick: no I/O. */
    fun searchFilters(query: String): SearchFilters = NO_FILTERS

    /** [query] with [flag] turned on or off. */
    fun searchWithFlag(
        query: String,
        flag: SearchFlag,
        on: Boolean,
    ): String = query

    /** [query] without its `from:` terms. */
    fun searchWithoutFrom(query: String): String = query

    /** [query] limited to days [afterDay] (inclusive) to [beforeDay] (exclusive), days since 1970-01-01. */
    fun searchWithDates(
        query: String,
        afterDay: Long?,
        beforeDay: Long?,
    ): String = query

    /** [query] limited to accounts matching [account], or every account with null. */
    fun searchWithAccount(
        query: String,
        account: String?,
    ): String = query

    /** [query] limited to messages with colour flag [label] (#262), or any with null. */
    fun searchWithLabel(
        query: String,
        label: ColourFlag?,
    ): String = query

    /**
     * Wakes every snooze that is due and starts moving those messages back; returns every "back from
     * snooze" notice not acknowledged yet, for a notification. Each comes back until
     * [ackWokenSnoozes], at most 3 times (#1350). @throws SnoozeFailure
     */
    suspend fun wakeDueSnoozes(): List<WokenMessage> = emptyList()

    /**
     * [wakeDueSnoozes] without starting the app's own replay of the woken accounts: for a caller that
     * replays them itself and retries ([app.mailcrane.work.SnoozeWorker], then
     * [app.mailcrane.work.SnoozeReplayWorker]), so each is replayed once.
     */
    suspend fun wakeDueSnoozesWithoutReplay(): List<WokenMessage> = wakeDueSnoozes()

    /**
     * Acknowledges "back from snooze" notices ([WokenMessage.noticeId]) once they are posted, or
     * deliberately not: [wakeDueSnoozes] doesn't return them again. @throws SnoozeFailure
     */
    suspend fun ackWokenSnoozes(noticeIds: List<Long>) {}

    /** The Unified Inbox: every account's inbox, newest first (M4-01). */
    suspend fun listUnifiedInbox(
        offset: Int,
        limit: Int,
    ): List<MessageSummary> = emptyList()

    /** Syncs every account's inbox; one account failing doesn't stop the others. @throws SyncFailure if all fail */
    suspend fun syncUnifiedInbox(): UnifiedSyncReport = UnifiedSyncReport()

    /** Unread messages across every account's inbox. */
    suspend fun unifiedUnreadCount(): Int = 0

    /**
     * Runs a rule on the messages now in [folderId] of [accountId] and sends the changes to the server;
     * returns how many messages it changed (M4-09). @throws RulesFailure
     */
    suspend fun runRuleOnExisting(
        ruleId: Long,
        folderId: Long,
        accountId: Long,
    ): Int = 0

    /**
     * How many messages now in [folderId] the rule matches, so the app can ask before [runRuleOnExisting]
     * (#1369). Changes nothing. @throws RulesFailure
     */
    suspend fun countRuleMatches(
        ruleId: Long,
        folderId: Long,
    ): Int = 0

    /** Conversations with messages in the folder, newest first (M4-02). */
    suspend fun listThreads(
        folderId: Long,
        offset: Int,
        limit: Int,
    ): List<ThreadSummary> = emptyList()

    /**
     * The conversation each of [messageIds] is in, as message id to thread id (#2336), for the threads view to find
     * the row of an open message that isn't its conversation's newest. A message not threaded yet, or gone, is left
     * out. Reads only; at most 16 ids are read. @throws SyncFailure
     */
    suspend fun threadIdsOf(messageIds: List<Long>): Map<Long, Long> = emptyMap()

    /**
     * A conversation's messages across folders, oldest first: the newest 500 by arrival, and up to 250 older ones
     * that are unread or in [keep] (#2905), so a message the screen shows doesn't leave once it is read. Opened from
     * a conversation row of a Trash or Spam folder ([originFolderId], #2150), that folder's messages of it instead,
     * as the row counted them; null (the Unified Inbox, search) or any other folder reads across folders.
     */
    suspend fun listThreadMessages(
        threadId: Long,
        originFolderId: Long? = null,
        keep: List<Long> = emptyList(),
    ): List<MessageSummary> = emptyList()

    /**
     * [listThreadMessages], with how many messages of the conversation it left out and where the next older page
     * starts (#2935, #2931): null when nothing is left out. By default, a read that left nothing out.
     */
    suspend fun readConversation(
        threadId: Long,
        originFolderId: Long? = null,
        keep: List<Long> = emptyList(),
    ): ThreadMessageList = ThreadMessageList(listThreadMessages(threadId, originFolderId, keep), 0u, null)

    /**
     * The next 250 messages of a conversation older than [before] by arrival (#2931), oldest first, leaving out
     * the ones in [keep] (already shown), as [readConversation] reads them from the same [originFolderId]; with
     * how many are left out after them and where the page after this one starts.
     */
    suspend fun listOlderThreadMessages(
        threadId: Long,
        originFolderId: Long?,
        before: ArrivalKey,
        keep: List<Long>,
    ): ThreadMessageList = ThreadMessageList(emptyList(), 0u, null)

    /**
     * Which of [messageIds] are still listed in folder [folderId] (null: the Unified Inbox), not moved away,
     * deleted or flagged deleted (#580). None when unknown. @throws SyncFailure
     */
    suspend fun stillListed(
        folderId: Long?,
        messageIds: List<Long>,
    ): List<Long> = emptyList()

    /**
     * The draft to edit when message [messageId] is tapped (#1043), or null to read it: the message itself in a
     * Drafts folder, or the account's Drafts copy of a message flagged `\Draft` elsewhere. Tapped in a folder's
     * list, search, a conversation or All inboxes, such a message opens that draft in compose. @throws SyncFailure
     */
    suspend fun draftToEdit(messageId: Long): Long? = null

    /** The next time a snoozed message wakes (Unix seconds), or null. @throws SnoozeFailure */
    suspend fun nextSnoozeWake(): Long? = null

    /**
     * The accounts with work left for the server, in id order: a queued action, or a woken snooze whose
     * move back isn't done (#1470). [app.mailcrane.work.SnoozeReplayWorker] replays each of them.
     * @throws SnoozeFailure
     */
    suspend fun accountsWithServerWork(): List<Long> = emptyList()

    /**
     * Sends [accountId]'s queued actions (snoozes and wakes included) to the server now, once, and
     * returns how many are left to retry; 1 when the sync failed. For [app.mailcrane.work.SnoozeWorker]
     * and [app.mailcrane.work.SnoozeReplayWorker], which retry through WorkManager (#1387, #1470).
     */
    suspend fun replayActionsNow(accountId: Long): UInt = 0u

    /**
     * Sends [accountId]'s local changes (queued actions and saved drafts) to the server soon, retrying with
     * back-off while some are left, as after an action. Returns at once. For a draft saved on close (#1471).
     */
    fun pushLocalChangesSoon(accountId: Long) {}
}

/** The folder id the apps use for the Unified Inbox, every account's inbox together (M4-01). */
const val UNIFIED_FOLDER_ID = -1L

/** A query with no filters. */
val NO_FILTERS = SearchFilters(emptyList(), false, false, false, null, null, null, null)

/** How long Undo is offered after archiving or deleting with a swipe. */
const val UNDO_WINDOW_MS = 5_000L

/**
 * How long the core holds an undoable action before any replay may send it: `UNDO_HOLD_MS` in
 * mailcrane-core's actions.rs, the Undo window plus a second's margin (#640).
 */
const val UNDO_HOLD_MS = 6_000L

/** Forwards events from the core to every collector of [flow]. Called by the core on any thread. */
private class EventHub : CoreEventListener {
    private val sinks = CopyOnWriteArraySet<(CoreEvent) -> Unit>()

    override fun onEvent(event: CoreEvent) {
        sinks.forEach { it(event) }
    }

    fun flow(): Flow<CoreEvent> =
        callbackFlow {
            val sink: (CoreEvent) -> Unit = { trySend(it) }
            sinks += sink
            awaitClose { sinks -= sink }
            // Never block the core's thread; events are small and rare.
        }.buffer(Channel.UNLIMITED)
}

/**
 * Calls the core through the generated UniFFI bindings. [dbPath] is the app's database file. Also
 * starts and stops live updates, so their events reach the same [events] flow.
 */
class UniffiMailboxCore(
    private val dbPath: String,
    private val io: CoroutineDispatcher = Dispatchers.IO,
) : MailboxCore,
    FolderAdminCore,
    MessageCore,
    LiveUpdatesEngine,
    AccountRemoval,
    AccountServers,
    NotificationsCore,
    JmapPushCore {
    private val hub = EventHub()

    // Created on first use, so the native library loads only when mail is needed. The system
    // resolver finds the account's ManageSieve server through SRV (M4-23).
    private val engine by lazy { SyncEngine(dbPath, hub).also { it.setPlatformDns(AndroidDns()) } }

    override val events: Flow<CoreEvent> = hub.flow()

    /** Closes the reused mail connections (issue #294). Blocking: call it off the main thread. */
    fun closeConnections(reason: CloseReason) {
        engine.closeConnections(reason)
    }

    /**
     * Makes every running live update (IMAP IDLE) reconnect now, skipping its back-off (M4-05):
     * the default network changed or came back. Returns at once; any thread.
     */
    fun reconnectLiveUpdates() {
        engine.reconnectLiveUpdates()
    }

    /** Reports the device conditions for background downloads (M4-25). Cheap; any thread. */
    fun setDeviceConditions(conditions: DeviceConditions) {
        engine.setDeviceConditions(conditions)
    }

    override suspend fun listMessages(
        folderId: Long,
        offset: Int,
        limit: Int,
    ): List<MessageSummary> =
        withContext(io) {
            listMessages(dbPath, folderId, offset.coerceAtLeast(0).toUInt(), limit.coerceAtLeast(0).toUInt())
        }

    override suspend fun fetchBodyFollowing(messageId: Long): FollowedBody =
        withContext(io) { engine.fetchBodyFollowing(messageId) }

    override suspend fun syncFolder(folderId: Long) {
        withContext(io) { engine.syncFolder(folderId) }
    }

    override suspend fun loadOlder(
        folderId: Long,
        count: Int,
    ): Int =
        withContext(io) {
            engine.loadOlder(folderId, count.coerceAtLeast(0).toUInt()).toInt().coerceAtLeast(0)
        }

    override suspend fun refreshFolders(accountId: Long): Long? = withContext(io) { engine.refreshFolders(accountId) }

    override suspend fun syncFolderInBackground(folderId: Long) {
        withContext(io) { engine.syncFolderInBackground(folderId) }
    }

    override suspend fun refreshFoldersInBackground(accountId: Long): Long? =
        withContext(io) { engine.refreshFoldersInBackground(accountId) }

    override suspend fun getMessage(
        messageId: Long,
        allowRemote: Boolean,
    ): MessageDetail = withContext(io) { getMessage(dbPath, messageId, allowRemote) }

    override suspend fun fetchBody(messageId: Long) {
        withContext(io) { engine.fetchBody(messageId) }
    }

    override suspend fun markRead(messageId: Long) {
        try {
            applyAction(messageId, MessageAction.MarkRead)
        } catch (_: ActionFailure.NotFound) {
            // The message is gone, not its folder (#748).
            throw SyncFailure.Failed(SyncErrorKind.MESSAGE_GONE)
        } catch (_: ActionFailure) {
            throw SyncFailure.Failed(SyncErrorKind.STORAGE)
        }
    }

    override suspend fun takeNewMail(): List<NewMailNotification> = withContext(io) { engine.takeNewMail() }

    override suspend fun registerPush(
        endpoint: String,
        p256dh: String?,
        auth: String?,
    ): Int =
        withContext(io) {
            try {
                engine.registerJmapPush(endpoint, p256dh, auth).toInt()
            } catch (_: SyncFailure) {
                0
            }
        }

    override suspend fun answerPush(body: ByteArray): Boolean = withContext(io) { engine.answerJmapPush(body) }

    override suspend fun unregisterPush() {
        withContext(io) { engine.unregisterJmapPush() }
    }

    override suspend fun backgroundSync(deadlineSeconds: Int) {
        withContext(io) { engine.backgroundSync(deadlineSeconds.coerceAtLeast(1).toUInt()) }
    }

    override suspend fun ackNewMail(mail: List<NewMailNotification>) = withContext(io) { engine.ackNewMail(mail) }

    override suspend fun noLongerNew(shown: List<ShownNotification>): List<ShownNotification> =
        withContext(io) {
            engine.noLongerNew(shown)
        }

    override suspend fun applyAction(
        messageId: Long,
        action: MessageAction,
    ) {
        val account = withContext(io) { engine.applyAction(listOf(messageId), action) }
        if (account != null) replaySoon(account)
    }

    override suspend fun swipeAction(
        messageId: Long,
        action: MessageAction,
        undoable: Boolean,
    ) {
        // Undoable: the core holds it for the window, so no other replay sends it meanwhile (#640).
        val account =
            withContext(io) {
                if (undoable) {
                    engine.applyUndoableAction(listOf(messageId), action)
                } else {
                    engine.applyAction(listOf(messageId), action)
                }
            }
        if (account != null) replaySoon(account, if (undoable) UNDO_HOLD_MS + HOLD_SLACK_MS else 0)
    }

    override suspend fun undoAction(messageId: Long): Boolean = withContext(io) { engine.undoAction(messageId) }

    override suspend fun bulkAction(
        selection: BulkSelection,
        action: MessageAction,
        undoable: Boolean,
    ): BulkApplied {
        val applied =
            withContext(io) {
                if (undoable) {
                    engine.applyUndoableBulkAction(selection, action)
                } else {
                    engine.applyBulkAction(selection, action)
                }
            }
        applied.accountIds.forEach { replaySoon(it, if (undoable) UNDO_HOLD_MS + HOLD_SLACK_MS else 0) }
        return applied
    }

    override suspend fun undoBulk(messageIds: List<Long>): BulkUndo =
        withContext(io) { engine.undoBulkAction(messageIds) }

    override suspend fun blockCandidates(selection: BulkSelection): List<BlockCandidate> =
        withContext(io) { blockCandidates(dbPath, selection) }

    override suspend fun blockSenders(choices: List<BlockChoice>): BlockApplied {
        val applied = withContext(io) { engine.blockSenders(choices) }
        applied.accountIds.forEach { replaySoon(it, UNDO_HOLD_MS + HOLD_SLACK_MS) }
        return applied
    }

    // The moves first, as the hold is running out; when they fail, nothing was undone.
    override suspend fun undoBlock(applied: BlockApplied): BulkUndo =
        withContext(io) {
            val undone =
                try {
                    engine.undoBulkAction(applied.messageIds)
                } catch (_: ActionFailure) {
                    throw BlockFailure.Storage()
                }
            applied.added.forEach { unblockSender(dbPath, it.accountId, it.kind, it.value) }
            undone
        }

    override suspend fun blockAgain(
        accountId: Long,
        entry: BlockedSenderInfo,
    ) {
        // No messages to move, so it needs no Trash and queues nothing.
        withContext(io) { engine.blockSender(accountId, entry.kind, entry.value, emptyList()) }
    }

    override suspend fun pendingColourNotices(): List<Long> = withContext(io) { engine.pendingColourNotices() }

    override suspend fun colourNoticeShown(accountId: Long) = withContext(io) { engine.colourNoticeShown(accountId) }

    override suspend fun countDeletedForGood(selection: BulkSelection): Int =
        withContext(io) { engine.countDeletedForGood(selection) }.coerceAtMost(Int.MAX_VALUE.toUInt()).toInt()

    override suspend fun snooze(
        messageId: Long,
        wakeAt: Long,
    ) {
        withContext(io) { engine.snoozeMessages(listOf(messageId), wakeAt) }.forEach { replaySoon(it) }
    }

    override suspend fun unsnooze(messageId: Long) {
        withContext(io) { engine.unsnoozeMessages(listOf(messageId)) }.forEach { replaySoon(it) }
    }

    override suspend fun snoozeInfo(messageId: Long): SnoozeInfo? = withContext(io) { engine.snoozeInfo(messageId) }

    override suspend fun wakeDueSnoozes(): List<WokenMessage> {
        val woken = withContext(io) { engine.wakeDueSnoozes() }
        woken.map { it.accountId }.distinct().forEach { replaySoon(it) }
        return woken
    }

    override suspend fun wakeDueSnoozesWithoutReplay(): List<WokenMessage> = withContext(io) { engine.wakeDueSnoozes() }

    override suspend fun ackWokenSnoozes(noticeIds: List<Long>) = withContext(io) { engine.ackWokenSnoozes(noticeIds) }

    override suspend fun nextSnoozeWake(): Long? = withContext(io) { engine.nextSnoozeWake() }

    override suspend fun accountsWithServerWork(): List<Long> = withContext(io) { engine.accountsWithServerWork() }

    override suspend fun replayActionsNow(accountId: Long): UInt =
        withContext(io) {
            try {
                engine.replayActions(accountId)
            } catch (_: SyncFailure) {
                1u
            }
        }

    override suspend fun listUnifiedInbox(
        offset: Int,
        limit: Int,
    ): List<MessageSummary> =
        withContext(io) {
            listUnifiedInbox(dbPath, offset.coerceAtLeast(0).toUInt(), limit.coerceAtLeast(0).toUInt())
        }

    override suspend fun syncUnifiedInbox(): UnifiedSyncReport {
        // An account signed out for receiving makes no login (#766): not tried, not a failure; its banner
        // shows instead (#770). Signed out for sending only, it still syncs.
        val inboxes =
            withContext(io) {
                listAccounts(dbPath).filterNot { it.receivingSignedOut }.mapNotNull { account ->
                    listFolders(dbPath, account.id)
                        .firstOrNull { it.role == FolderRole.INBOX }
                        ?.let { account to it.id }
                }
            }
        // Accounts sync side by side; each has its own lock in the core.
        val failures =
            coroutineScope {
                inboxes
                    .map { (account, inbox) ->
                        async(io) {
                            try {
                                engine.syncFolder(inbox)
                                null
                            } catch (e: SyncFailure.Failed) {
                                AccountSyncFailure(account.id, account.email, e.kind)
                            }
                        }
                    }.awaitAll()
                    .filterNotNull()
            }
        // Every account tried failed: as before, the list's own error, a sign-in first so the accounts are
        // read again.
        if (inboxes.isNotEmpty() && failures.size == inboxes.size) {
            val first = failures.firstOrNull { it.kind == SyncErrorKind.SIGN_IN_AGAIN } ?: failures.first()
            throw SyncFailure.Failed(first.kind)
        }
        return UnifiedSyncReport(failures)
    }

    override suspend fun unifiedUnreadCount(): Int =
        withContext(io) {
            try {
                unifiedUnreadCount(dbPath).coerceAtMost(Int.MAX_VALUE.toULong()).toInt()
            } catch (_: SyncFailure) {
                0
            }
        }

    override suspend fun runRuleOnExisting(
        ruleId: Long,
        folderId: Long,
        accountId: Long,
    ): Int {
        val changed = withContext(io) { engine.runRuleOnExisting(ruleId, folderId).toInt() }
        if (changed > 0) replaySoon(accountId)
        return changed
    }

    override suspend fun countRuleMatches(
        ruleId: Long,
        folderId: Long,
    ): Int = withContext(io) { engine.countRuleMatches(ruleId, folderId).toInt() }

    override suspend fun listThreads(
        folderId: Long,
        offset: Int,
        limit: Int,
    ): List<ThreadSummary> =
        withContext(io) {
            listThreads(dbPath, folderId, offset.coerceAtLeast(0).toUInt(), limit.coerceAtLeast(0).toUInt())
        }

    override suspend fun threadIdsOf(messageIds: List<Long>): Map<Long, Long> =
        withContext(io) { threadIdsOfMessages(dbPath, messageIds).associate { it.messageId to it.threadId } }

    override suspend fun listThreadMessages(
        threadId: Long,
        originFolderId: Long?,
        keep: List<Long>,
    ): List<MessageSummary> = readConversation(threadId, originFolderId, keep).messages

    override suspend fun readConversation(
        threadId: Long,
        originFolderId: Long?,
        keep: List<Long>,
    ): ThreadMessageList = withContext(io) { listThreadMessages(dbPath, threadId, originFolderId, keep) }

    override suspend fun listOlderThreadMessages(
        threadId: Long,
        originFolderId: Long?,
        before: ArrivalKey,
        keep: List<Long>,
    ): ThreadMessageList =
        withContext(io) {
            listOlderThreadMessages(dbPath, threadId, originFolderId, before.arrival, before.id, keep)
        }

    override suspend fun stillListed(
        folderId: Long?,
        messageIds: List<Long>,
    ): List<Long> = withContext(io) { messagesStillListed(dbPath, folderId, messageIds) }

    override suspend fun draftToEdit(messageId: Long): Long? = withContext(io) { draftToEdit(dbPath, messageId) }

    override suspend fun searchMessages(
        accountId: Long,
        folderId: Long?,
        query: String,
        limit: Int,
        offset: Int,
    ): List<MessageSummary> =
        withContext(io) {
            searchMessages(
                dbPath,
                accountId,
                folderId,
                wellFormedUtf16(query),
                limit.coerceAtLeast(0).toUInt(),
                offset.coerceAtLeast(0).toUInt(),
            )
        }

    override suspend fun searchServer(
        folderId: Long,
        query: String,
    ): ServerSearchResult = withContext(io) { engine.searchServer(folderId, wellFormedUtf16(query)) }

    override suspend fun canSearchServer(folderId: Long): Boolean =
        withContext(io) { canSearchServer(dbPath, folderId) }

    override suspend fun unsearchedTextCount(
        accountId: Long?,
        query: String,
        folderId: Long?,
    ): Int =
        withContext(io) {
            minOf(
                searchUnsearchedCount(dbPath, accountId, folderId, wellFormedUtf16(query)),
                Int.MAX_VALUE.toUInt(),
            ).toInt()
        }

    override suspend fun droppedTextCount(
        accountId: Long?,
        query: String,
        folderId: Long?,
    ): Int =
        withContext(io) {
            minOf(
                searchBudgetDroppedCount(dbPath, accountId, folderId, wellFormedUtf16(query)),
                Int.MAX_VALUE.toUInt(),
            ).toInt()
        }

    override suspend fun searchMayAskServer(): Boolean = withContext(io) { engine.searchMayAskServer() }

    override suspend fun indexingText(
        accountId: Long?,
        query: String,
    ): Boolean = withContext(io) { engine.indexingTextForQuery(accountId, wellFormedUtf16(query)) }

    override suspend fun searchMatchesNow(
        accountId: Long,
        query: String,
        messageIds: List<Long>,
        shownIds: List<Long>,
    ): List<MessageSummary> =
        withContext(io) {
            searchMatchesNow(dbPath, accountId, wellFormedUtf16(query), messageIds, shownIds)
        }

    override suspend fun searchMatchesNowEveryAccount(
        query: String,
        messageIds: List<Long>,
        shownIds: List<Long>,
    ): List<MessageSummary> =
        withContext(io) { searchMatchesNowEveryAccount(dbPath, wellFormedUtf16(query), messageIds, shownIds) }

    override suspend fun searchInboxes(): List<SearchInbox> =
        withContext(io) {
            listAccounts(dbPath).mapNotNull { account ->
                listFolders(dbPath, account.id)
                    .firstOrNull { it.role == FolderRole.INBOX }
                    ?.let { SearchInbox(account.id, it.id, account.receivingSignedOut, account.color) }
            }
        }

    override suspend fun searchServerWouldAsk(
        query: String,
        folderId: Long,
    ): Boolean = withContext(io) { searchServerWouldAsk(dbPath, wellFormedUtf16(query), folderId) }

    override suspend fun searchAllAccounts(
        query: String,
        limit: Int,
        offset: Int,
    ): List<MessageSummary> =
        withContext(io) {
            searchAllAccounts(
                dbPath,
                wellFormedUtf16(query),
                limit.coerceAtLeast(0).toUInt(),
                offset.coerceAtLeast(0).toUInt(),
            )
        }

    override suspend fun searchDrafts(
        accountId: Long?,
        query: String,
        shownIds: List<Long>,
        limit: Int,
    ): List<DraftSearchResult> =
        withContext(io) {
            app.mailcrane.core.searchDrafts(
                dbPath,
                accountId,
                wellFormedUtf16(query),
                shownIds,
                limit.coerceAtLeast(0).toUInt(),
            )
        }

    override fun searchFilters(query: String): SearchFilters = app.mailcrane.core.searchFilters(wellFormedUtf16(query))

    override fun searchWithFlag(
        query: String,
        flag: SearchFlag,
        on: Boolean,
    ): String = app.mailcrane.core.searchWithFlag(wellFormedUtf16(query), flag, on)

    override fun searchWithoutFrom(query: String): String = app.mailcrane.core.searchWithoutFrom(wellFormedUtf16(query))

    override fun searchWithDates(
        query: String,
        afterDay: Long?,
        beforeDay: Long?,
    ): String = app.mailcrane.core.searchWithDates(wellFormedUtf16(query), afterDay, beforeDay)

    override fun searchWithAccount(
        query: String,
        account: String?,
    ): String = app.mailcrane.core.searchWithAccount(wellFormedUtf16(query), account?.let(::wellFormedUtf16))

    override fun searchWithLabel(
        query: String,
        label: ColourFlag?,
    ): String = app.mailcrane.core.searchWithLabel(wellFormedUtf16(query), label)

    // Replays outlive the screen that started them (an archived message's screen closes at once).
    private val background = CoroutineScope(SupervisorJob() + io)
    private val replays = ConcurrentHashMap<Long, Job>()

    override fun pushLocalChangesSoon(accountId: Long) = replaySoon(accountId)

    /**
     * Sends the account's queued actions to the server now, then again with back-off while some are
     * left (offline, or the server busy). One loop per account; a newer action restarts it.
     */
    private fun replaySoon(
        accountId: Long,
        firstDelayMs: Long = 0,
    ) {
        replays[accountId]?.cancel()
        replays[accountId] =
            background.launch {
                delay(firstDelayMs)
                var wait = FIRST_RETRY_MS
                while (true) {
                    val left =
                        try {
                            engine.replayActions(accountId).toInt()
                        } catch (_: SyncFailure) {
                            -1
                        }
                    if (left == 0) break
                    // Held for an Undo window or backing off: wait until the next one is due, rather than
                    // a back-off that would leave it late (#644 review). Otherwise back off.
                    val untilDue = untilNextDue(accountId)
                    if (untilDue != null) {
                        delay(untilDue)
                    } else {
                        delay(wait)
                        wait = (wait * 2).coerceAtMost(MAX_RETRY_MS)
                    }
                }
            }
    }

    /** Milliseconds until the account's next queued action is due, if that is in the future. */
    private fun untilNextDue(accountId: Long): Long? {
        val due =
            try {
                engine.nextActionDue(accountId)
            } catch (_: ActionFailure) {
                null
            } ?: return null
        val wait = due * 1_000 - System.currentTimeMillis() + HOLD_SLACK_MS
        return if (wait > 0) wait.coerceAtMost(MAX_RETRY_MS) else null
    }

    private companion object {
        const val FIRST_RETRY_MS = 5_000L
        const val MAX_RETRY_MS = 600_000L

        /** After a held action's due time, so the replay finds it due: the core rounds it up to a second. */
        const val HOLD_SLACK_MS = 1_500L
    }

    override suspend fun unsubscribeOptions(messageId: Long): UnsubscribeInfo? =
        withContext(io) {
            try {
                unsubscribeOptions(dbPath, messageId)
            } catch (_: UnsubscribeFailure) {
                null
            }
        }

    override suspend fun oneClickUnsubscribe(messageId: Long): OneClickResult =
        withContext(io) { oneClickUnsubscribe(dbPath, messageId) }

    override suspend fun saveAttachment(
        messageId: Long,
        partId: String,
        destDir: String,
    ): String = withContext(io) { saveAttachment(dbPath, messageId, partId, destDir) }

    override fun attachmentAsksFirst(
        name: String,
        savedName: String,
        mimeType: String,
    ): Boolean = app.mailcrane.core.attachmentAsksFirst(name, savedName, mimeType)

    override fun inlineParts(messageId: Long): Map<String, InlinePart?>? =
        getInlineParts(dbPath, messageId)?.let { images ->
            buildMap {
                // The core lists them in body order; the first part with an id is the one shown. An image too large
                // to come with the others is left out (#1377 review): null, so it's read alone.
                for (image in images) {
                    if (image.contentId in this) continue
                    put(image.contentId, if (image.leftOut) null else InlinePart(image.mimeType, image.bytes))
                }
            }
        }

    override fun inlinePart(
        messageId: Long,
        contentId: String,
    ): InlinePart? = getInlinePart(dbPath, messageId, contentId)

    override fun closeMessage(messageId: Long) = closeMessage(dbPath, messageId)

    override suspend fun trustImageSender(
        accountId: Long,
        kind: TrustKind,
        value: String,
    ) = withContext(io) { trustImageSender(dbPath, accountId, kind, value) }

    override suspend fun shareText(messageId: Long): ShareText? = withContext(io) { shareText(dbPath, messageId) }

    override suspend fun printDocument(
        messageId: Long,
        allowRemote: Boolean,
        labels: PrintLabels,
    ): String? = withContext(io) { printDocument(dbPath, messageId, allowRemote, labels) }

    override suspend fun listFolders(accountId: Long): List<FolderSummary> =
        withContext(io) { listFolders(dbPath, accountId) }

    override suspend fun folderExists(folderId: Long): Boolean = withContext(io) { folderExists(dbPath, folderId) }

    override suspend fun canManageFolders(accountId: Long): Boolean =
        withContext(io) { canManageFolders(dbPath, accountId) }

    override suspend fun createFolder(
        accountId: Long,
        parentId: Long?,
        name: String,
    ): Long = withContext(io) { engine.createFolder(accountId, parentId, wellFormedUtf16(name)) }

    override suspend fun renameFolder(
        folderId: Long,
        name: String,
    ) = withContext(io) { engine.renameFolder(folderId, wellFormedUtf16(name)) }

    override suspend fun moveFolder(
        folderId: Long,
        parentId: Long?,
    ) = withContext(io) { engine.moveFolder(folderId, parentId) }

    override suspend fun deleteFolder(folderId: Long) = withContext(io) { engine.deleteFolder(folderId) }

    override suspend fun moveTargets(folderId: Long): MoveTargets = withContext(io) { moveTargets(dbPath, folderId) }

    // Live updates: blocking calls, made off the main thread by LiveUpdatesObserver. Failures
    // also arrive as SyncError events.
    // A failed read keeps the accounts read before (#792): an empty list silently stopped live updates for
    // every account. Logged by kind only.
    private val liveAccounts =
        LastGood(emptyList<Long>()) { e ->
            val kind = (e as? SyncFailure.Failed)?.kind ?: e::class.simpleName
            android.util.Log.w(CoreLog.TAG, "account ids unreadable: $kind")
        }

    override fun accountIds(): List<Long> = liveAccounts.read { engine.accountIds() }

    override fun start(accountId: Long): Boolean =
        try {
            engine.startLiveUpdates(accountId)
            // An action held for its Undo window when the app was killed is sent when the window ends,
            // not at some later sync (#644 review).
            untilNextDue(accountId)?.let { replaySoon(accountId, it) }
            true
        } catch (e: SyncFailure) {
            false
        }

    override fun stop(accountId: Long) = engine.stopLiveUpdates(accountId)

    // Checked, then saved while the account's syncs wait; only its connections move (#1460).
    override suspend fun updateServers(
        accountId: Long,
        incoming: ServerConfig,
        outgoing: ServerConfig,
        password: String?,
    ) = withContext(io) { engine.updateAccountServers(accountId, incoming, outgoing, password) }

    // Stops the account's live updates and closes its connections, then removes it (#1452).
    override suspend fun remove(accountId: Long) = withContext(io) { engine.removeAccount(accountId) }
}

/** One account the Unified Inbox couldn't sync (#770): which, and why. */
data class AccountSyncFailure(
    val accountId: Long,
    val email: String,
    val kind: SyncErrorKind,
)

/**
 * How a Unified Inbox sync went, per account (#770). Accounts signed out for receiving aren't tried and aren't
 * failures: their banner shows instead (#766).
 */
data class UnifiedSyncReport(
    val failures: List<AccountSyncFailure> = emptyList(),
)

/**
 * An account's Inbox, which search from All inboxes asks (#1573); [signedOut] for receiving, so not asked. [color] is
 * the account's marker colour, as its rows show it.
 */
data class SearchInbox(
    val accountId: Long,
    val folderId: Long,
    val signedOut: Boolean = false,
    val color: UInt = 0u,
)
