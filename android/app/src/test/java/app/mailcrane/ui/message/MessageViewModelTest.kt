package app.mailcrane.ui.message

import androidx.lifecycle.SavedStateHandle
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.core.ActionFailure
import app.mailcrane.core.AttachmentFailure
import app.mailcrane.core.AttachmentInfo
import app.mailcrane.core.AuthResult
import app.mailcrane.core.AuthVerdict
import app.mailcrane.core.BlockApplied
import app.mailcrane.core.BlockCandidate
import app.mailcrane.core.BlockChoice
import app.mailcrane.core.BlockFailure
import app.mailcrane.core.BlockedEntry
import app.mailcrane.core.BlockedSenderKind
import app.mailcrane.core.BulkSelection
import app.mailcrane.core.ColourFlag
import app.mailcrane.core.CoreEvent
import app.mailcrane.core.FollowedBody
import app.mailcrane.core.ImageTrustOffer
import app.mailcrane.core.InlinePart
import app.mailcrane.core.LinkCheck
import app.mailcrane.core.LinkChecker
import app.mailcrane.core.LinkCleaner
import app.mailcrane.core.LinkText
import app.mailcrane.core.LinkWarning
import app.mailcrane.core.MessageAction
import app.mailcrane.core.MessageAddress
import app.mailcrane.core.MessageBody
import app.mailcrane.core.MessageCore
import app.mailcrane.core.MessageDetail
import app.mailcrane.core.OneClickResult
import app.mailcrane.core.PrintLabels
import app.mailcrane.core.Priority
import app.mailcrane.core.SenderCheck
import app.mailcrane.core.SenderTrustChanges
import app.mailcrane.core.ShareText
import app.mailcrane.core.SnoozeFailure
import app.mailcrane.core.SnoozeInfo
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.core.SyncFailure
import app.mailcrane.core.TrustKind
import app.mailcrane.core.TrustedImagesFailure
import app.mailcrane.core.UNDO_WINDOW_MS
import app.mailcrane.core.UnsubscribeFailure
import app.mailcrane.core.UnsubscribeInfo
import app.mailcrane.core.UnsubscribeMailto
import app.mailcrane.security.AppLock
import app.mailcrane.settings.AppSettings
import app.mailcrane.settings.FakeAppSettings
import app.mailcrane.settings.GatedAppSettings
import app.mailcrane.settings.MarkReadMode
import app.mailcrane.settings.SwipeAction
import app.mailcrane.ui.ViewModelsUnderTest
import app.mailcrane.ui.components.UndoClock
import app.mailcrane.ui.components.first
import app.mailcrane.ui.compose.ComposePrefill
import app.mailcrane.ui.messagelist.BlockedUndo
import app.mailcrane.ui.messagelist.HandedUndo
import app.mailcrane.ui.messagelist.UndoHandOff
import app.mailcrane.ui.messagelist.UndoOffer
import app.mailcrane.ui.messagelist.errorText
import app.mailcrane.work.FakeSnoozes
import app.mailcrane.work.FolderRefresher
import app.mailcrane.work.SnoozeWakeSchedule
import app.mailcrane.work.SnoozeWaker
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.ConcurrentLinkedQueue
import java.util.concurrent.CountDownLatch
import java.util.concurrent.atomic.AtomicInteger
import kotlin.concurrent.thread
import kotlin.random.Random

private const val ID = 42L

private val NoCleaning = LinkCleaner { it }

/** Stands in for the core: marks the link so the tests can see whether it was cleaned. */
private val MarkingCleaner = LinkCleaner { "cleaned:$it" }

private fun messageViewModel(
    core: MessageCore = FakeMessageCore(),
    settings: AppSettings = FakeAppSettings(),
    cleaner: LinkCleaner = NoCleaning,
    checker: LinkChecker = NoWarnings,
    trust: SenderTrustChanges = SenderTrustChanges(),
    clock: UndoClock = UndoClock { 0L },
    handOff: UndoHandOff = UndoHandOff(),
    refresher: FolderRefresher = FolderRefresher {},
    snoozeWakes: SnoozeWakeSchedule = SnoozeWakeSchedule {},
    saved: SavedStateHandle = SavedStateHandle(),
    markWhenShown: Boolean = false,
    appLock: AppLock? = null,
) = madeViewModels.make(MessageViewModel::class) {
    MessageViewModel(
        core,
        settings,
        cleaner,
        checker,
        trust,
        clock,
        handOff,
        refresher,
        snoozeWakes,
        appLock ?: AppLock(settings),
        saved,
        ID,
        markWhenShown,
    )
}

/** Every view model a test made: `@After` clears them before `resetMain()`, so none outlives its test (#2003). */
private val madeViewModels = ViewModelsUnderTest()

private const val ACCOUNT = 3L

private val NoWarnings =
    LinkChecker { _, url, _ -> LinkCheck(url.substringAfter("://").substringBefore('/'), "", false, emptyList()) }

private fun warning(vararg warnings: LinkWarning) =
    LinkChecker { _, _, _ -> LinkCheck("example.net", "example.net", false, warnings.toList()) }

private fun detail(
    body: MessageBody,
    isSeen: Boolean = false,
    isFlagged: Boolean = false,
) = MessageDetail(
    priority = Priority.NORMAL,
    id = ID,
    folderId = 7,
    from = MessageAddress("Ana", "ana@example.org"),
    to = listOf(MessageAddress("", "bob@example.com")),
    cc = emptyList(),
    date = 1_772_445_600,
    subject = "Hi",
    isSeen = isSeen,
    isFlagged = isFlagged,
    body = body,
    attachments = emptyList(),
)

private fun html(
    remoteBlocked: UInt,
    allowRemote: Boolean,
) = MessageBody.Html(
    html = "<p>remote=$allowRemote</p>",
    remoteBlocked = remoteBlocked,
    trackersRemoved = 0u,
    trackers = emptyList(),
    links = HTML_LINKS,
)

private val LABELS = PrintLabels("Subject", "From", "To", "Cc", "Date", "2 Mar 2026, 10:00")

private val HTML_LINKS = listOf(LinkText("https://example.net/login", "https://example.com/login"))

/** #3025: the open message's sender, as the core offers to block them. */
private val SENDER = BlockCandidate(9, "ana@example.org", "ana@example.org", "example.org", "example.org", listOf(ID))
private val BLOCK_SENDER = BlockChoice(9, BlockedSenderKind.ADDRESS, "ana@example.org", listOf(ID))

private fun blockApplied(waking: UInt = 0u) =
    BlockApplied(
        listOf(9),
        listOf(ID),
        listOf(BlockedEntry(9, BlockedSenderKind.ADDRESS, "ana@example.org")),
        waking,
    )

private class FakeMessageCore(
    var downloaded: Boolean = true,
    var seen: Boolean = false,
    var remoteBlocked: UInt = 2u,
    var plain: Boolean = false,
) : MessageCore {
    /** #3025: "Block sender" for the open message. */
    var blockFailure: BlockFailure? = null
    var blockWaking = 0u
    val blockCalls = mutableListOf<List<BlockChoice>>()
    val candidateReads = mutableListOf<BulkSelection>()
    var duringCandidateRead: () -> Unit = {}

    override suspend fun blockCandidates(selection: BulkSelection): List<BlockCandidate> {
        candidateReads += selection
        duringCandidateRead()
        return listOf(SENDER)
    }

    override suspend fun blockSenders(choices: List<BlockChoice>): BlockApplied {
        blockCalls += choices
        blockFailure?.let { throw it }
        return blockApplied(blockWaking)
    }

    // Runs while a save is under way, before the file is written (#526).
    var duringSave: () -> Unit = {}

    // The core's answer to "does opening this ask first?" (#1264): name, saved name, type.
    var asksFirst: (String, String, String) -> Boolean = { _, _, _ -> false }

    override fun attachmentAsksFirst(
        name: String,
        savedName: String,
        mimeType: String,
    ): Boolean = asksFirst(name, savedName, mimeType)

    // Writes a real file, as the core does (#526).
    override suspend fun saveAttachment(
        messageId: Long,
        partId: String,
        destDir: String,
    ): String {
        duringSave()
        java.io.File(destDir).mkdirs()
        return java.io
            .File(destDir, partId.substringAfterLast('/') + ".txt")
            .apply { writeText("text") }
            .path
    }

    override val events = MutableSharedFlow<CoreEvent>(extraBufferCapacity = 8)

    val calls = mutableListOf<String>()
    var fetchFailure: SyncErrorKind? = null
    var markReadFailure: SyncErrorKind? = null

    /** When set, [markRead] waits for it, so a test can act while the call is still running. */
    var markReadGate: kotlinx.coroutines.CompletableDeferred<Unit>? = null

    /**
     * Each message's inline images; a message missing here has no body downloaded (null from the core). An image
     * mapped to null is too large to come with the others: [large] has it.
     */
    val parts = mutableMapOf<Long, Map<String, InlinePart?>>()

    /** The images [inlinePart] reads alone, by message (#1377 review). */
    val large = mutableMapOf<Long, Map<String, InlinePart>>()

    /** Every Content-ID read alone. */
    val singleReads = ConcurrentLinkedQueue<String>()

    /** Every id the inline images were read for (#1377). */
    val inlineReads = ConcurrentLinkedQueue<Long>()

    /** Runs inside each inline images read, while the view model waits for it. */
    var duringInlineRead: () -> Unit = {}

    /** When set, the inline images read fails with this. */
    var inlineFailure: SyncErrorKind? = null

    /** A trusted sender's images load without the tap (#555): what the core reports. */
    var imagesAllowed = false

    /** The body's OpenPGP state (#2764): null for a message that isn't signed or encrypted. */
    var crypto: app.mailcrane.core.CryptoStatus? = null

    /** Who the core offers to trust (#555): set when the sender's mail passed authentication. */
    var offer: ImageTrustOffer? = null

    /** Every sender trusted, as (account, kind, value) (#555). */
    val trusted = mutableListOf<Triple<Long, TrustKind, String>>()

    /** When true, trusting a sender fails as a storage error would. */
    var trustFails = false

    override suspend fun trustImageSender(
        accountId: Long,
        kind: TrustKind,
        value: String,
    ) {
        if (trustFails) throw TrustedImagesFailure.Storage()
        trusted += Triple(accountId, kind, value)
        imagesAllowed = true
    }

    /** The sender check's verdict to report, or null for no chip (M5-08). */
    var verdict: AuthVerdict? = null

    /** The account the core says the message is in (#1068); 0, as an older core sends, when unset. */
    var accountId: Long = 0

    override suspend fun getMessage(
        messageId: Long,
        allowRemote: Boolean,
    ): MessageDetail {
        assertTrue("$messageId", messageId == ID || messageId == movedTo)
        if (allowRemote) {
            holdRemoteGet?.let {
                holdRemoteGet = null
                it.await()
            }
        }
        holdGet?.let {
            holdGet = null
            it.await()
        }
        // The real core: once #1026's refresh dropped the gone original's row, it says MESSAGE_GONE (#1120).
        if (messageId == ID && rowDropped) throw SyncFailure.Failed(SyncErrorKind.MESSAGE_GONE)
        getFailure?.let { throw SyncFailure.Failed(it) }
        if (messageId == movedTo) copyGetFailure?.let { throw SyncFailure.Failed(it) }
        gets += messageId
        calls += "get(remote=$allowRemote)"
        val body =
            when {
                !downloaded -> MessageBody.NotDownloaded
                plain -> MessageBody.Plain("Hello")
                // As the real core: a trusted sender's body comes with its images, nothing blocked (#555).
                else -> html(if (allowRemote || imagesAllowed) 0u else remoteBlocked, allowRemote)
            }
        val check =
            verdict?.let {
                SenderCheck(
                    trusted = true,
                    verdict = it,
                    spf = AuthResult.PASS,
                    spfDomain = null,
                    dkim = AuthResult.PASS,
                    dkimDomain = null,
                    dmarc = AuthResult.PASS,
                    dmarcDomain = null,
                )
            }
        return detail(body, seen).copy(
            senderCheck = check,
            imagesAllowed = imagesAllowed,
            imageTrustOffer = offer,
            accountId = accountId,
            crypto = crypto,
        )
    }

    override suspend fun fetchBody(messageId: Long) {
        calls += "fetch"
        // Only the message opened fails; its moved copy downloads (#748).
        if (messageId == ID) fetchFailure?.let { throw SyncFailure.Failed(it) }
        downloaded = true
    }

    /** Where the opened message moved, as the core's follow finds it (#748); null when it's simply gone. */
    var movedTo: Long? = null

    /**
     * The gone original's row was dropped by #1026's background refresh: reading it says MESSAGE_GONE, as the real
     * core does, and nothing can follow it any more (#1120). Until then a follow searches again.
     */
    var rowDropped = false

    /** When set, reading the message fails with this, as a passing storage or network error would (#2007). */
    var getFailure: SyncErrorKind? = null

    /** Fails a read of the moved copy ([movedTo]) only, after a follow found it (#2137 review). */
    var copyGetFailure: SyncErrorKind? = null

    /** How often the view model asked the core to fetch with a move followed. */
    var followed = 0

    /** Every id [getMessage] was asked for. */
    val gets = mutableListOf<Long>()

    /** Every id an action was applied to (#1025). */
    val actedOn = mutableListOf<Long>()

    /** The moved copy's own download fails with this (#986). */
    var copyFailure: SyncErrorKind? = null

    /** Where the core found the gone message without opening it: a kind and that folder (#979). */
    var locatedIn: Pair<SyncErrorKind, Long>? = null

    override suspend fun fetchBodyFollowing(messageId: Long): FollowedBody {
        followed++
        if (messageId == ID && fetchFailure == SyncErrorKind.MESSAGE_GONE) {
            // Like the core: the opened message's folder (7) holds a gone row (#1026).
            val stale = listOf(7L)
            // Found on the server where it can't be opened from yet, or in Trash or Spam (#979).
            locatedIn?.let { (kind, folder) -> return FollowedBody(ID, kind, stale, folder) }
            val copy = movedTo ?: return FollowedBody(ID, SyncErrorKind.MESSAGE_GONE, stale, null)
            // The copy's body is downloaded, or its id comes back with the failure.
            copyFailure?.let { return FollowedBody(copy, it, stale, null) }
            fetchBody(copy)
            return FollowedBody(copy, null, stale, null)
        }
        fetchBody(messageId)
        return FollowedBody(messageId, null, emptyList(), null)
    }

    override suspend fun markRead(messageId: Long) {
        calls += "markRead"
        markReadGate?.await()
        markReadFailure?.let { throw SyncFailure.Failed(it) }
        seen = true
    }

    override fun inlineParts(messageId: Long): Map<String, InlinePart?>? {
        inlineReads += messageId
        duringInlineRead()
        inlineFailure?.let { throw SyncFailure.Failed(it) }
        return parts[messageId]
    }

    /** What Share asks the core for, and what it answers (#1407); null as for a body not downloaded. */
    var shared: ShareText? = ShareText("Hi", "Hello")
    var printed: String? = "<html>print</html>"
    var sharePrintFailure: SyncErrorKind? = null

    override suspend fun shareText(messageId: Long): ShareText? {
        calls += "share($messageId)"
        sharePrintGate?.await()
        sharePrintFailure?.let { throw SyncFailure.Failed(it) }
        return shared
    }

    var printLabels: PrintLabels? = null

    /** Holds Share and Print in the core until completed, for the double-tap test. */
    var sharePrintGate: CompletableDeferred<Unit>? = null

    override suspend fun printDocument(
        messageId: Long,
        allowRemote: Boolean,
        labels: PrintLabels,
    ): String? {
        calls += "print($messageId, remote=$allowRemote)"
        printLabels = labels
        sharePrintGate?.await()
        sharePrintFailure?.let { throw SyncFailure.Failed(it) }
        return printed
    }

    override fun inlinePart(
        messageId: Long,
        contentId: String,
    ): InlinePart? {
        singleReads += contentId
        return large[messageId]?.get(contentId)
    }

    // The messages the screen closed (#1514).
    val closed = mutableListOf<Long>()

    // Completes when the second close of `ID` is recorded (#2312), so a test waits on the close itself, not a poll.
    val closedTwice = CompletableDeferred<Unit>()

    override fun closeMessage(messageId: Long) {
        // A card's close after its read comes from an IO thread (#2220 self-review).
        val twice =
            synchronized(closed) {
                closed += messageId
                closed.count { it == ID } >= 2
            }
        if (twice) closedTwice.complete(Unit)
    }

    val actions = mutableListOf<MessageAction>()
    var actionFailure: ActionFailure? = null
    var unsubscribe: UnsubscribeInfo? = null
    var unsubscribeFailure: UnsubscribeFailure? = null
    var oneClickResult = OneClickResult.CONFIRMED

    override suspend fun unsubscribeOptions(messageId: Long): UnsubscribeInfo? = unsubscribe

    /** The next one-click request waits for this before it ends (#3181 self-review). */
    var holdOneClick: CompletableDeferred<Unit>? = null

    override suspend fun oneClickUnsubscribe(messageId: Long): OneClickResult {
        calls += "oneClick"
        holdOneClick?.let {
            holdOneClick = null
            it.await()
        }
        unsubscribeFailure?.let { throw it }
        return oneClickResult
    }

    var snoozeInfo: SnoozeInfo? = null
    var snoozeFailure: SnoozeFailure? = null

    override suspend fun snooze(
        messageId: Long,
        wakeAt: Long,
    ) {
        assertEquals(ID, messageId)
        snoozeFailure?.let { throw it }
        calls += "snooze($wakeAt)"
    }

    override suspend fun unsnooze(messageId: Long) {
        snoozeFailure?.let { throw it }
        calls += "unsnooze"
    }

    var snoozeInfoFailure: SnoozeFailure? = null

    override suspend fun snoozeInfo(messageId: Long): SnoozeInfo? {
        snoozeInfoFailure?.let { throw it }
        return snoozeInfo
    }

    override suspend fun applyAction(
        messageId: Long,
        action: MessageAction,
    ) {
        // The opened message, or its copy after a followed move (#1025).
        assertTrue("$messageId", messageId == ID || messageId == movedTo)
        actedOn += messageId
        holdNext?.let {
            holdNext = null
            it.await()
        }
        actionFailure?.let { throw it }
        if (action == refuse) throw ActionFailure.NotFound()
        actions += action
    }

    /** What [countDeletedForGood] says: a Delete of the message would be for good (in Trash). */
    var inTrash = false

    /** The re-check fails with this. */
    var countFailure: ActionFailure? = null

    /** Runs inside each count, while the view model waits for it (#1790 review). */
    var duringCount: () -> Unit = {}

    override suspend fun countDeletedForGood(selection: BulkSelection): Int {
        duringCount()
        countFailure?.let { throw it }
        return if (inTrash) selection.messageIds.size else 0
    }

    /** Actions sent through the held path (as a swipe), with whether they were undoable (#1008). */
    val swiped = mutableListOf<Pair<MessageAction, Boolean>>()

    override suspend fun swipeAction(
        messageId: Long,
        action: MessageAction,
        undoable: Boolean,
    ) {
        // The opened message, or its copy after a followed move (#1025).
        assertTrue("$messageId", messageId == ID || messageId == movedTo)
        actedOn += messageId
        actionFailure?.let { throw it }
        duringSwipe()
        swiped += action to undoable
    }

    /** Runs inside each held action, while the view model waits for it (#1068 review). */
    var duringSwipe: () -> Unit = {}

    /** The next action waits for this before it lands. */
    var holdNext: CompletableDeferred<Unit>? = null

    /** The next read with remote images waits for this (#555 self-review). */
    var holdRemoteGet: CompletableDeferred<Unit>? = null

    /** The next read of the message waits for this (#2220). */
    var holdGet: CompletableDeferred<Unit>? = null

    /** This action is refused. */
    var refuse: MessageAction? = null
}

@OptIn(ExperimentalCoroutinesApi::class)
class MessageViewModelTest {
    @Before
    fun setUp() {
        Dispatchers.setMain(UnconfinedTestDispatcher())
    }

    @After
    fun tearDown() {
        try {
            madeViewModels.clear()
        } finally {
            Dispatchers.resetMain()
        }
    }

    private fun ready(vm: MessageViewModel) = vm.state.value as MessageState.Ready

    @Test
    fun aClearedProviderServerNameDropsTheVerdictAtOnce() {
        // M5-08: the setting is saved, then cleared, while this message screen stays alive.
        val core = FakeMessageCore().apply { verdict = AuthVerdict.VERIFIED }
        val trust = SenderTrustChanges()
        val vm = messageViewModel(core = core, trust = trust)
        val shown = { (vm.state.value as MessageState.Ready).message.senderCheck?.verdict }
        assertEquals(AuthVerdict.VERIFIED, shown())

        core.verdict = null
        trust.changed()
        assertNull(shown())
        assertTrue(vm.state.value is MessageState.Ready)

        core.verdict = AuthVerdict.VERIFIED
        trust.changed()
        assertEquals(AuthVerdict.VERIFIED, shown())
    }

    @Test
    fun opens_a_stored_message_with_remote_images_blocked_and_marks_it_read() =
        runTest {
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            val state = ready(vm)
            assertFalse(state.remoteAllowed)
            assertTrue(state.showRemoteBanner)
            assertEquals(listOf("get(remote=false)", "markRead"), core.calls)
        }

    @Test
    fun downloads_the_body_first_when_it_is_not_stored() =
        runTest {
            val core = FakeMessageCore(downloaded = false)
            val vm = messageViewModel(core)
            assertTrue(ready(vm).message.body is MessageBody.Html)
            assertEquals(listOf("get(remote=false)", "fetch", "get(remote=false)", "markRead"), core.calls)
        }

    @Test
    fun a_read_message_is_not_marked_again() =
        runTest {
            val core = FakeMessageCore(seen = true)
            messageViewModel(core)
            assertFalse("markRead" in core.calls)
        }

    @Test
    fun load_remote_images_refetches_with_remote_allowed_for_this_message() =
        runTest {
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            vm.loadRemoteImages()
            val state = ready(vm)
            assertTrue(state.remoteAllowed)
            assertFalse(state.showRemoteBanner)
            assertEquals("<p>remote=true</p>", (state.message.body as MessageBody.Html).html)
            assertEquals(listOf("get(remote=false)", "markRead", "get(remote=true)"), core.calls)

            // A second tap does nothing; a retry keeps the choice.
            vm.loadRemoteImages()
            vm.load()
            assertEquals("get(remote=true)", core.calls.last())

            // Another message starts blocked again.
            val other = messageViewModel(FakeMessageCore())
            assertFalse(ready(other).remoteAllowed)
        }

    @Test
    fun no_banner_when_nothing_was_blocked_or_for_plain_text() =
        runTest {
            assertFalse(ready(messageViewModel(FakeMessageCore(remoteBlocked = 0u))).showRemoteBanner)
            assertFalse(ready(messageViewModel(FakeMessageCore(plain = true))).showRemoteBanner)
        }

    @Test
    fun a_message_moved_on_the_server_opens_where_it_went() =
        runTest {
            // #748: a search hit whose message was moved: the core's follow opens the copy.
            val core = FakeMessageCore(downloaded = false)
            core.fetchFailure = SyncErrorKind.MESSAGE_GONE
            core.movedTo = 8
            val vm = messageViewModel(core)
            assertTrue(vm.state.value is MessageState.Ready)
            assertEquals(1, core.followed)
            // The copy is what's shown, not the gone original (#962 self-review), with its body (#986).
            assertEquals(8L, core.gets.last())
            val ready = vm.state.value as MessageState.Ready
            assertFalse(ready.message.body is MessageBody.NotDownloaded)
        }

    @Test
    fun after_following_a_move_the_shown_id_and_leaving_name_the_copy() =
        runTest {
            // #1025: the screen and J/K must act on the copy shown, not the gone original.
            val core = FakeMessageCore(downloaded = false)
            core.fetchFailure = SyncErrorKind.MESSAGE_GONE
            core.movedTo = 8
            val vm = messageViewModel(core)
            assertEquals(8L, vm.shownId.value)
            vm.archive(ACCOUNT)
            assertEquals(MessageEffect.Left(8), vm.effects.first())
            assertEquals(listOf(8L), core.actedOn)
        }

    @Test
    fun without_a_follow_the_shown_id_is_the_opened_one() =
        runTest {
            val vm = messageViewModel(FakeMessageCore())
            assertEquals(ID, vm.shownId.value)
            vm.delete(ACCOUNT)
            assertEquals(MessageEffect.Left(ID), vm.effects.first())
        }

    @Test
    fun retry_after_the_moved_copy_failed_to_download_loads_the_copy() =
        runTest {
            // #986: the copy was found but its body failed offline; Retry must load the copy, whatever
            // happened to the gone original's row meanwhile.
            val core = FakeMessageCore(downloaded = false)
            core.fetchFailure = SyncErrorKind.MESSAGE_GONE
            core.movedTo = 8
            core.copyFailure = SyncErrorKind.NETWORK
            val vm = messageViewModel(core)
            assertEquals(MessageState.Failed(SyncErrorKind.NETWORK), vm.state.value)
            core.copyFailure = null
            val before = core.gets.size
            vm.load()
            assertTrue(vm.state.value is MessageState.Ready)
            assertEquals(listOf(8L, 8L), core.gets.drop(before))
        }

    @Test
    fun an_open_the_server_never_answers_fails_with_timeout_and_retry_fetches_again() =
        runTest {
            // #2340: the core gives up on a silent server after about 20 s with TIMEOUT; the card leaves the
            // loading bar for the error, and Retry asks the core again.
            val core = FakeMessageCore(downloaded = false)
            core.fetchFailure = SyncErrorKind.TIMEOUT
            val vm = messageViewModel(core)
            assertEquals(MessageState.Failed(SyncErrorKind.TIMEOUT), vm.state.value)
            assertEquals(1, core.calls.count { it == "fetch" })
            core.fetchFailure = null
            vm.load()
            assertTrue(vm.state.value is MessageState.Ready)
            assertEquals(2, core.calls.count { it == "fetch" })
        }

    @Test
    fun a_message_gone_without_a_copy_says_so_not_folder_gone() =
        runTest {
            val core = FakeMessageCore(downloaded = false)
            core.fetchFailure = SyncErrorKind.MESSAGE_GONE
            val vm = messageViewModel(core)
            assertEquals(MessageState.Failed(SyncErrorKind.MESSAGE_GONE), vm.state.value)
            assertEquals(R.string.sync_error_message_gone, errorText(SyncErrorKind.MESSAGE_GONE))
        }

    @Test
    fun a_message_the_server_sent_without_its_body_says_so_not_a_timeout() =
        runTest {
            // #2478: the server answered without the body; its own words, not the timeout's.
            val core = FakeMessageCore(downloaded = false)
            core.fetchFailure = SyncErrorKind.NO_BODY
            val vm = messageViewModel(core)
            assertEquals(MessageState.Failed(SyncErrorKind.NO_BODY), vm.state.value)
            assertEquals(R.string.sync_error_no_body, errorText(SyncErrorKind.NO_BODY))
            assertEquals(R.string.sync_error_timeout, errorText(SyncErrorKind.TIMEOUT))
        }

    @Test
    fun a_gone_message_asks_for_its_folder_to_be_refreshed_in_the_background() =
        runTest {
            // #1026: no sync on the open path; one background refresh of the folder (7) instead.
            val refreshed = mutableListOf<Long>()
            val core = FakeMessageCore(downloaded = false)
            core.fetchFailure = SyncErrorKind.MESSAGE_GONE
            val vm = messageViewModel(core, refresher = { refreshed += it })
            assertEquals(MessageState.Failed(SyncErrorKind.MESSAGE_GONE), vm.state.value)
            assertEquals(listOf(7L), refreshed)
        }

    @Test
    fun the_folders_refreshed_are_the_ones_the_core_names() =
        runTest {
            // #1026: the core decides. An offline failure names none; a followed move names the original's folder.
            val refreshed = mutableListOf<Long>()
            val offline = FakeMessageCore(downloaded = false)
            offline.fetchFailure = SyncErrorKind.NETWORK
            messageViewModel(offline, refresher = { refreshed += it })
            assertEquals(emptyList<Long>(), refreshed)
            val moved = FakeMessageCore(downloaded = false)
            moved.fetchFailure = SyncErrorKind.MESSAGE_GONE
            moved.movedTo = 8
            messageViewModel(moved, refresher = { refreshed += it })
            assertEquals(listOf(7L), refreshed)
        }

    // #1120: once a follow has found where the message went, the screen keeps it where the core can't say
    // anything new (the gone original's row dropped), across a reload and a re-created view model.
    private fun foundIn(
        kind: SyncErrorKind,
        folder: Long,
    ) = FakeMessageCore(downloaded = false).apply {
        fetchFailure = SyncErrorKind.MESSAGE_GONE
        locatedIn = kind to folder
    }

    private var now = 0L
    private val clock = UndoClock { now }

    @Test
    fun aRecreatedViewModelKeepsWhereItWent() =
        runTest {
            for ((kind, folder) in listOf(
                SyncErrorKind.MESSAGE_IN_TRASH to 12L,
                SyncErrorKind.MESSAGE_IN_SPAM to 13L,
                SyncErrorKind.MESSAGE_MOVED to 14L,
            )) {
                val core = foundIn(kind, folder)
                val saved = SavedStateHandle()
                messageViewModel(core, saved = saved, clock = clock)
                core.rowDropped = true
                val again = messageViewModel(core, saved = saved, clock = clock)
                assertEquals("$kind", MessageState.Failed(kind, folder), again.state.value)
                assertEquals("$kind: nothing to follow", 1, core.followed)
            }
        }

    @Test
    fun aRotationKeepsWhereItWent() =
        runTest {
            // A kept view model reloads on a configuration change (onShown).
            val core = foundIn(SyncErrorKind.MESSAGE_IN_TRASH, 12)
            val vm = messageViewModel(core, clock = clock)
            core.rowDropped = true
            vm.onShown()
            vm.onShown()
            assertEquals(MessageState.Failed(SyncErrorKind.MESSAGE_IN_TRASH, 12), vm.state.value)
        }

    @Test
    fun retryAfterTheRowWentKeepsWhereItWent() =
        runTest {
            val core = foundIn(SyncErrorKind.MESSAGE_IN_TRASH, 12)
            val vm = messageViewModel(core, clock = clock)
            core.rowDropped = true
            vm.load()
            assertEquals(MessageState.Failed(SyncErrorKind.MESSAGE_IN_TRASH, 12), vm.state.value)
        }

    @Test
    fun aFollowThatFindsNothingNowForgetsWhereItWent() =
        runTest {
            // #1133 review: while the row is there, a follow searches the server; "found nothing" (deleted for good
            // from Trash) is news, not something to cover with the old location.
            val core = foundIn(SyncErrorKind.MESSAGE_IN_TRASH, 12)
            val saved = SavedStateHandle()
            val vm = messageViewModel(core, saved = saved, clock = clock)
            core.locatedIn = null
            vm.load()
            assertEquals(MessageState.Failed(SyncErrorKind.MESSAGE_GONE, null), vm.state.value)
            core.rowDropped = true
            assertEquals(
                MessageState.Failed(SyncErrorKind.MESSAGE_GONE, null),
                messageViewModel(core, saved = saved, clock = clock).state.value,
            )
        }

    @Test
    fun theShownQuoteIsKeptInTheSavedState() =
        runTest {
            // #1603 QA row 3: the two-pane layout composes the reader in another place, so the choice lives here.
            val saved = SavedStateHandle()
            val vm = messageViewModel(saved = saved)
            assertNull(vm.quoteShownFor.value)
            vm.toggleQuote(ID)
            assertEquals(ID, vm.quoteShownFor.value)
            // A new view model on the same saved state (the process was stopped) still shows it.
            assertEquals(ID, messageViewModel(saved = saved).quoteShownFor.value)
            vm.toggleQuote(ID)
            assertNull(vm.quoteShownFor.value)
        }

    @Test
    fun showTheRestIsSavedForTheMessage() =
        runTest {
            // #2250 QA row 4: a rotation reads the message again through the loading state, so the count lives here.
            val saved = SavedStateHandle()
            val vm = messageViewModel(saved = saved)
            assertEquals(PlainShown(), PlainShown.from(vm.plainShown.value))
            vm.showMorePlain(ID, quoted = false)
            val more = PlainShown(ID, PLAIN_SHOWN_CHARS * 2, PLAIN_SHOWN_CHARS)
            assertEquals(more, PlainShown.from(vm.plainShown.value))
            // A new view model on the same saved state (the process was stopped) still shows it.
            assertEquals(more, PlainShown.from(messageViewModel(saved = saved).plainShown.value))
        }

    @Test
    fun retryReplacesTheSavedLocation() =
        runTest {
            val core = foundIn(SyncErrorKind.MESSAGE_IN_TRASH, 12)
            val saved = SavedStateHandle()
            val vm = messageViewModel(core, saved = saved, clock = clock)
            core.locatedIn = SyncErrorKind.MESSAGE_MOVED to 5
            vm.load()
            assertEquals(MessageState.Failed(SyncErrorKind.MESSAGE_MOVED, 5), vm.state.value)
            core.rowDropped = true
            assertEquals(
                MessageState.Failed(SyncErrorKind.MESSAGE_MOVED, 5),
                messageViewModel(core, saved = saved, clock = clock).state.value,
            )
        }

    @Test
    fun whereItWentExpires() =
        runTest {
            // #1133 review: it never outlives what it describes for long, process death included.
            val core = foundIn(SyncErrorKind.MESSAGE_IN_TRASH, 12)
            val saved = SavedStateHandle()
            messageViewModel(core, saved = saved, clock = clock)
            core.rowDropped = true
            now += WHERE_IT_WENT_MS + 1
            assertEquals(
                MessageState.Failed(SyncErrorKind.MESSAGE_GONE),
                messageViewModel(core, saved = saved, clock = clock).state.value,
            )
        }

    @Test
    fun aLaterFailureWithNoLocationReplacesTheKeptOne() =
        runTest {
            // The copy found, but its body failed offline: the old location isn't kept.
            val core = foundIn(SyncErrorKind.MESSAGE_MOVED, 5)
            val saved = SavedStateHandle()
            val vm = messageViewModel(core, saved = saved, clock = clock)
            core.locatedIn = null
            core.movedTo = 8
            core.copyFailure = SyncErrorKind.NETWORK
            vm.load()
            assertEquals(MessageState.Failed(SyncErrorKind.NETWORK, null), vm.state.value)
            assertEquals(null, saved.get<String>("follow-$ID-kind"))
        }

    @Test
    fun aRecreatedViewModelOpensTheCopyAgain() =
        runTest {
            val core = FakeMessageCore(downloaded = false)
            core.fetchFailure = SyncErrorKind.MESSAGE_GONE
            core.movedTo = 8
            val saved = SavedStateHandle()
            messageViewModel(core, saved = saved)
            val again = messageViewModel(core, saved = saved)
            assertEquals(8L, again.shownId.value)
            assertTrue(again.state.value is MessageState.Ready)
            assertEquals("the copy opens with no new follow", 1, core.followed)
        }

    @Test
    fun a_message_found_elsewhere_names_its_folder_without_opening() =
        runTest {
            // #979: moved where it can't be opened yet, or into Trash or Spam: the folder is named, nothing opens.
            for (kind in listOf(
                SyncErrorKind.MESSAGE_MOVED,
                SyncErrorKind.MESSAGE_IN_TRASH,
                SyncErrorKind.MESSAGE_IN_SPAM,
            )) {
                val core = FakeMessageCore(downloaded = false)
                core.fetchFailure = SyncErrorKind.MESSAGE_GONE
                core.locatedIn = kind to 12L
                val vm = messageViewModel(core)
                assertEquals(MessageState.Failed(kind, movedTo = 12), vm.state.value)
                assertEquals(listOf(ID), core.gets)
            }
        }

    @Test
    fun a_moved_message_of_another_account_keeps_its_account() =
        runTest {
            // #1856: the folder it moved to is in the message's own account, which the screen may not be showing.
            val core = foundIn(SyncErrorKind.MESSAGE_MOVED, 12).apply { accountId = 2L }
            val saved = SavedStateHandle()
            val vm = messageViewModel(core, saved = saved, clock = clock)
            assertEquals(MessageState.Failed(SyncErrorKind.MESSAGE_MOVED, 12, 2), vm.state.value)
            assertEquals(2L, saved.get<Long>("follow-$ID-account"))
        }

    @Test
    fun a_recreated_view_model_keeps_the_account_of_where_it_went() =
        runTest {
            // The saved failure comes back through the screen's return (#1120) and through the gone branch, where
            // the row was dropped and the core can only say MESSAGE_GONE.
            val core = foundIn(SyncErrorKind.MESSAGE_IN_TRASH, 12).apply { accountId = 2L }
            val saved = SavedStateHandle()
            messageViewModel(core, saved = saved, clock = clock)
            core.rowDropped = true
            val again = messageViewModel(core, saved = saved, clock = clock)
            assertEquals(MessageState.Failed(SyncErrorKind.MESSAGE_IN_TRASH, 12, 2), again.state.value)
            // Where it went is forgotten, and the account with it.
            core.locatedIn = null
            core.rowDropped = false
            again.load()
            assertEquals(MessageState.Failed(SyncErrorKind.MESSAGE_GONE, null, null), again.state.value)
            assertNull(saved.get<Long>("follow-$ID-account"))
        }

    @Test
    fun a_failure_with_no_folder_to_name_has_no_account() =
        runTest {
            val core = FakeMessageCore(downloaded = false).apply { accountId = 2L }
            core.fetchFailure = SyncErrorKind.NETWORK
            assertEquals(MessageState.Failed(SyncErrorKind.NETWORK, null, null), messageViewModel(core).state.value)
        }

    @Test
    fun a_failed_download_shows_the_error_and_retry_recovers() =
        runTest {
            val core = FakeMessageCore(downloaded = false)
            core.fetchFailure = SyncErrorKind.NETWORK
            val vm = messageViewModel(core)
            assertEquals(MessageState.Failed(SyncErrorKind.NETWORK), vm.state.value)
            assertFalse("markRead" in core.calls)

            core.fetchFailure = null
            vm.load()
            assertTrue(vm.state.value is MessageState.Ready)
            assertEquals("markRead", core.calls.last())
        }

    @Test
    fun a_second_tap_while_marking_read_never_shows_it_read_if_marking_fails() =
        runTest {
            // #372 review: the second tap skipped the core and set isSeen while the first call still ran; the
            // first then failed, and the toolbar said "Mark as unread" for an unread message.
            val settings = FakeAppSettings().apply { markRead.value = MarkReadMode.MANUAL }
            val core = FakeMessageCore()
            val vm = messageViewModel(core, settings)
            core.markReadGate = kotlinx.coroutines.CompletableDeferred()
            core.markReadFailure = SyncErrorKind.NETWORK
            vm.markReadByHand()
            vm.markReadByHand()
            core.markReadGate?.complete(Unit)
            assertEquals(1, core.calls.count { it == "markRead" })
            assertFalse("still unread", ready(vm).message.isSeen)
            // And it can be tried again.
            core.markReadFailure = null
            vm.markReadByHand()
            assertTrue(ready(vm).message.isSeen)
        }

    @Test
    fun a_failed_mark_read_still_shows_the_message() =
        runTest {
            val core = FakeMessageCore()
            core.markReadFailure = SyncErrorKind.STORAGE
            val vm = messageViewModel(core)
            assertTrue(vm.state.value is MessageState.Ready)
        }

    @Test
    fun inline_parts_come_from_this_message() =
        runTest {
            val png = InlinePart("image/png", byteArrayOf(1, 2, 3))
            val core = FakeMessageCore().apply { parts[ID] = mapOf("logo@example.org" to png) }
            val vm = messageViewModel(core)
            assertEquals(png, vm.inlinePart("logo@example.org"))
            assertNull(vm.inlinePart("other@example.org"))
        }

    @Test
    fun many_parallel_image_requests_read_the_message_once() =
        runTest {
            // #1377: 500 requests from 8 web view threads, 100 for real images and 400 for made-up ids.
            val real =
                (0 until 100).associate {
                    "img$it@example.org" to InlinePart("image/png", byteArrayOf(it.toByte()))
                }
            val core = FakeMessageCore().apply { parts[ID] = real }
            val vm = messageViewModel(core)
            val served = ConcurrentHashMap<String, InlinePart>()
            val misses = AtomicInteger()
            val fake = (0 until 400).map { "fake$it@example.org" }
            val ids = (real.keys + fake).shuffled(Random(1377))
            val start = CountDownLatch(1)
            val workers =
                (0 until 8).map { t ->
                    thread {
                        start.await()
                        for (cid in ids.filterIndexed { i, _ -> i % 8 == t }) {
                            val part = vm.inlinePart(cid)
                            if (part == null) misses.incrementAndGet() else served[cid] = part
                        }
                    }
                }
            start.countDown()
            workers.forEach { it.join(10_000) }
            assertEquals(listOf(ID), core.inlineReads.toList())
            assertEquals(real, served.toMap())
            assertEquals(400, misses.get())
        }

    @Test
    fun a_reload_reads_the_images_again() =
        runTest {
            val png = InlinePart("image/png", byteArrayOf(1))
            val core = FakeMessageCore().apply { parts[ID] = mapOf("logo@example.org" to png) }
            val vm = messageViewModel(core)
            vm.inlinePart("logo@example.org")
            vm.inlinePart("logo@example.org")
            assertEquals(1, core.inlineReads.size)
            vm.load()
            assertEquals(png, vm.inlinePart("logo@example.org"))
            assertEquals(2, core.inlineReads.size)
        }

    @Test
    fun a_request_after_the_close_reads_and_keeps_nothing() =
        runTest {
            // #1377 review: the view model outlives the screen on the back stack; after the close no (decrypted)
            // image may be read again or kept, large ones included.
            val png = InlinePart("image/png", byteArrayOf(1))
            val core =
                FakeMessageCore().apply {
                    parts[ID] = mapOf("logo@example.org" to png, "photo@example.org" to null)
                    large[ID] = mapOf("photo@example.org" to InlinePart("image/jpeg", byteArrayOf(2)))
                }
            val vm = messageViewModel(core)
            vm.closeDecryptedAttachments(release = {}, delete = {})
            assertNull(vm.inlinePart("logo@example.org"))
            assertNull(vm.inlinePart("photo@example.org"))
            assertTrue(core.inlineReads.isEmpty())
            assertTrue(core.singleReads.isEmpty())
            // Shown again: the message loads again, and so do its images.
            vm.onShown()
            vm.onShown()
            assertEquals(png, vm.inlinePart("logo@example.org"))
            assertEquals(1, core.inlineReads.size)
        }

    @Test
    fun a_rotation_still_serves_the_images() =
        runTest {
            val png = InlinePart("image/png", byteArrayOf(1))
            val core = FakeMessageCore().apply { parts[ID] = mapOf("logo@example.org" to png) }
            val vm = messageViewModel(core)
            assertEquals(png, vm.inlinePart("logo@example.org"))
            vm.closeDecryptedAttachments(keepOpened = true, release = {}, delete = {})
            assertEquals(png, vm.inlinePart("logo@example.org"))
            assertEquals(2, core.inlineReads.size)
        }

    @Test
    fun a_large_image_is_read_alone_and_never_kept() =
        runTest {
            // #1377 review: the core leaves a large photo out of the bulk read, so the view model holds at most
            // the core's cap; each request for the photo reads it alone.
            val png = InlinePart("image/png", byteArrayOf(1))
            val jpeg = InlinePart("image/jpeg", byteArrayOf(2))
            val core =
                FakeMessageCore().apply {
                    parts[ID] = mapOf("logo@example.org" to png, "photo@example.org" to null)
                    large[ID] = mapOf("photo@example.org" to jpeg)
                }
            val vm = messageViewModel(core)
            assertEquals(jpeg, vm.inlinePart("photo@example.org"))
            assertEquals(jpeg, vm.inlinePart("photo@example.org"))
            assertEquals(png, vm.inlinePart("logo@example.org"))
            // An id no part has costs no read of its own.
            assertNull(vm.inlinePart("other@example.org"))
            assertEquals(1, core.inlineReads.size)
            assertEquals(listOf("photo@example.org", "photo@example.org"), core.singleReads.toList())
        }

    @Test
    fun after_following_a_move_the_copys_images_are_served() =
        runTest {
            val first = InlinePart("image/png", byteArrayOf(1))
            val copy = InlinePart("image/png", byteArrayOf(8))
            val core =
                FakeMessageCore().apply {
                    parts[ID] = mapOf("logo@example.org" to first)
                    parts[8L] = mapOf("logo@example.org" to copy)
                }
            val vm = messageViewModel(core)
            assertEquals(first, vm.inlinePart("logo@example.org"))
            // Moved on the server: a reload follows it to its copy (#748).
            core.downloaded = false
            core.fetchFailure = SyncErrorKind.MESSAGE_GONE
            core.movedTo = 8
            vm.load()
            assertEquals(8L, vm.shownId.value)
            assertEquals(copy, vm.inlinePart("logo@example.org"))
            assertEquals(listOf(ID, 8L), core.inlineReads.toList())
        }

    @Test
    fun images_read_while_the_message_closes_are_not_kept() =
        runTest {
            val png = InlinePart("image/png", byteArrayOf(1))
            val core = FakeMessageCore().apply { parts[ID] = mapOf("logo@example.org" to png) }
            val vm = messageViewModel(core)
            // The screen closes while the core reads: that read answers its request, but isn't kept.
            core.duringInlineRead = {
                core.duringInlineRead = {}
                vm.closeDecryptedAttachments(release = {}, delete = {})
            }
            assertEquals(png, vm.inlinePart("logo@example.org"))
            assertNull(vm.inlinePart("logo@example.org"))
            assertEquals(1, core.inlineReads.size)
            vm.load()
            assertEquals(png, vm.inlinePart("logo@example.org"))
            assertEquals(2, core.inlineReads.size)
        }

    @Test
    fun requests_waiting_when_the_message_closes_read_nothing() =
        runTest {
            // #1377 self-review: a request queued behind the read must not read again after the close and keep
            // (decrypted) images in the view model, which the back stack keeps.
            val png = InlinePart("image/png", byteArrayOf(1))
            val core = FakeMessageCore().apply { parts[ID] = mapOf("logo@example.org" to png) }
            val vm = messageViewModel(core)
            val reading = CountDownLatch(1)
            val closed = CountDownLatch(1)
            core.duringInlineRead = {
                core.duringInlineRead = {}
                reading.countDown()
                closed.await()
            }
            val first = thread { vm.inlinePart("logo@example.org") }
            reading.await()
            var waiterGot: InlinePart? = png
            val waiter = thread { waiterGot = vm.inlinePart("logo@example.org") }
            // The waiter is queued on the read's lock before the screen closes; a regression fails, never hangs.
            val deadline = System.nanoTime() + 10_000_000_000
            while (waiter.state != Thread.State.BLOCKED) {
                assertTrue("the waiter never queued", System.nanoTime() < deadline)
                Thread.sleep(1)
            }
            vm.closeDecryptedAttachments(release = {}, delete = {})
            closed.countDown()
            first.join(10_000)
            waiter.join(10_000)
            assertNull(waiterGot)
            assertEquals(1, core.inlineReads.size)
            // Nothing of the closed open is kept, and nothing is read until the message loads again.
            assertNull(vm.inlinePart("logo@example.org"))
            vm.load()
            assertEquals(png, vm.inlinePart("logo@example.org"))
            assertEquals(2, core.inlineReads.size)
        }

    @Test
    fun no_body_or_a_failure_is_asked_again() =
        runTest {
            val png = InlinePart("image/png", byteArrayOf(1))
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            // No body yet: the core says null, and nothing is kept.
            assertNull(vm.inlinePart("logo@example.org"))
            core.parts[ID] = mapOf("logo@example.org" to png)
            core.inlineFailure = SyncErrorKind.STORAGE
            assertNull(vm.inlinePart("logo@example.org"))
            // A failure is never kept for the open: a short one doesn't leave the images broken until a reload.
            core.inlineFailure = null
            assertEquals(png, vm.inlinePart("logo@example.org"))
            assertEquals(png, vm.inlinePart("logo@example.org"))
            assertEquals(3, core.inlineReads.size)
        }

    @Test
    fun requests_waiting_on_a_failed_read_share_it() =
        runTest {
            // #1377 review: requests queued behind a read that fails get its answer, rather than each reading
            // again under the lock, one after another.
            val png = InlinePart("image/png", byteArrayOf(1))
            val core =
                FakeMessageCore().apply {
                    parts[ID] = mapOf("logo@example.org" to png)
                    inlineFailure = SyncErrorKind.STORAGE
                }
            val vm = messageViewModel(core)
            val reading = CountDownLatch(1)
            val release = CountDownLatch(1)
            core.duringInlineRead = {
                core.duringInlineRead = {}
                reading.countDown()
                release.await()
            }
            var firstGot: InlinePart? = png
            val first = thread { firstGot = vm.inlinePart("logo@example.org") }
            reading.await()
            var waiterGot: InlinePart? = png
            val waiter = thread { waiterGot = vm.inlinePart("logo@example.org") }
            val deadline = System.nanoTime() + 10_000_000_000
            while (waiter.state != Thread.State.BLOCKED) {
                assertTrue("the waiter never queued", System.nanoTime() < deadline)
                Thread.sleep(1)
            }
            release.countDown()
            first.join(10_000)
            waiter.join(10_000)
            assertNull(firstGot)
            assertNull(waiterGot)
            assertEquals(1, core.inlineReads.size)
            // A request after it asks again.
            core.inlineFailure = null
            assertEquals(png, vm.inlinePart("logo@example.org"))
            assertEquals(2, core.inlineReads.size)
        }

    @Test
    fun linksAreCleanedWhenTheSettingIsOn() =
        runTest {
            val vm = messageViewModel(settings = FakeAppSettings(cleanLinks = true), cleaner = MarkingCleaner)
            val link = "https://example.com/?utm_source=x"
            assertEquals("cleaned:$link", vm.linkToOpen(link))
        }

    @Test
    fun linksAreLeftAloneWhenTheSettingIsOff() =
        runTest {
            val settings = FakeAppSettings(cleanLinks = false)
            val vm = messageViewModel(settings = settings, cleaner = MarkingCleaner)
            val link = "https://example.com/?utm_source=x"
            assertEquals(link, vm.linkToOpen(link))

            settings.setCleanLinks(true)
            assertEquals("cleaned:https://example.com/", vm.linkToOpen("https://example.com/"))
        }

    @Test
    fun aWebLinkWaitsForConfirmationAndOpensOnlyAfterOpen() =
        runTest {
            val vm = messageViewModel()
            vm.onLinkTapped("https://example.com/a")
            assertEquals("https://example.com/a", vm.linkPreview.value?.url)
            vm.openPreviewedLink()
            assertNull(vm.linkPreview.value)
            assertEquals(MessageEffect.OpenLink("https://example.com/a"), vm.effects.first())
        }

    /** #1407: Share hands the core's subject and text to the screen, as they are. */
    @Test
    fun shareSendsTheCoresSubjectAndText() =
        runTest {
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            vm.share()
            assertEquals("share($ID)", core.calls.last())
            assertEquals(MessageEffect.Share("Hi", "Hello"), vm.effects.first())
        }

    /** #1407: Print asks for the document with the reader's own remote choice, and names the job after the subject. */
    @Test
    fun printUsesTheReadersRemoteChoice() =
        runTest {
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            vm.print(LABELS)
            assertEquals("print($ID, remote=false)", core.calls.last())
            assertEquals(LABELS, core.printLabels)
            val first = vm.effects.first() as MessageEffect.Print
            assertEquals(
                MessageEffect.Print("<html>print</html>", "Hi", false, ID, null),
                first.copy(generation = 0),
            )

            vm.loadRemoteImages()
            vm.backFromThePrint(first)
            vm.print(LABELS)
            assertEquals("print($ID, remote=true)", core.calls.last())
            assertEquals(
                MessageEffect.Print("<html>print</html>", "Hi", true, ID, null),
                (vm.effects.first() as MessageEffect.Print).copy(generation = 0),
            )
        }

    /**
     * #1407 review: a trusted sender's images show in the reader without the tap, and the core puts them in the print
     * document, so the print's web view loads them too.
     */
    @Test
    fun printLoadsATrustedSendersImages() =
        runTest {
            val core = FakeMessageCore()
            core.imagesAllowed = true
            val vm = messageViewModel(core)
            vm.print(LABELS)
            assertEquals("print($ID, remote=false)", core.calls.last())
            assertTrue((vm.effects.first() as MessageEffect.Print).allowRemote)
        }

    /** #555: a trusted sender's images load without the tap, and "Show images" isn't offered. */
    @Test
    fun aTrustedSendersImagesLoadWithoutTheTap() {
        val core = FakeMessageCore().apply { imagesAllowed = true }
        val state = ready(messageViewModel(core))
        assertTrue(state.remoteShown)
        assertFalse(state.showRemoteBanner)
        assertFalse(state.remoteAllowed)
    }

    /** #555: with no offer (the mail didn't pass authentication), "Always show images" saves nothing. */
    @Test
    fun withoutAnOfferTrustingSavesNothing() {
        val core = FakeMessageCore().apply { accountId = ACCOUNT }
        val trust = SenderTrustChanges()
        val vm = messageViewModel(core = core, trust = trust)
        vm.trustImages(TrustKind.ADDRESS)
        assertEquals(emptyList<Triple<Long, TrustKind, String>>(), core.trusted)
        assertEquals(0L, trust.version.value)
        assertTrue(ready(vm).showRemoteBanner)
    }

    /**
     * #555: trusting the offered address saves it for the message's account, tells every open message, and this one
     * shows its images; once the sender is removed (Settings bumps the same changes), it asks again.
     */
    @Test
    fun trustingTheAddressSavesItAndShowsTheImagesUntilRemoved() {
        val core =
            FakeMessageCore().apply {
                accountId = ACCOUNT
                offer = ImageTrustOffer("ana@example.org", "example.org")
            }
        val trust = SenderTrustChanges()
        val vm = messageViewModel(core = core, trust = trust)
        assertTrue(ready(vm).showRemoteBanner)

        vm.trustImages(TrustKind.ADDRESS)
        assertEquals(listOf(Triple(ACCOUNT, TrustKind.ADDRESS, "ana@example.org")), core.trusted)
        assertEquals(1L, trust.version.value)
        assertTrue(ready(vm).remoteShown)
        assertFalse(ready(vm).showRemoteBanner)

        core.imagesAllowed = false
        trust.changed()
        assertFalse(ready(vm).remoteShown)
        assertTrue(ready(vm).showRemoteBanner)
    }

    /** #555 self-review: a trust change mid-load doesn't leave "Show images" dead; the refresh loads them. */
    @Test
    fun aTrustChangeDuringShowImagesStillShowsThem() {
        val core = FakeMessageCore().apply { holdRemoteGet = CompletableDeferred() }
        val trust = SenderTrustChanges()
        val vm = messageViewModel(core = core, trust = trust)
        vm.loadRemoteImages()
        trust.changed()
        assertTrue(ready(vm).remoteAllowed)
        assertFalse(ready(vm).showRemoteBanner)
    }

    /** #555: "anyone at the domain" saves the offered domain, not the address. */
    @Test
    fun trustingTheDomainSavesTheDomain() {
        val core =
            FakeMessageCore().apply {
                accountId = ACCOUNT
                offer = ImageTrustOffer("ana@example.org", "example.org")
            }
        val vm = messageViewModel(core = core)
        vm.trustImages(TrustKind.DOMAIN)
        assertEquals(listOf(Triple(ACCOUNT, TrustKind.DOMAIN, "example.org")), core.trusted)
    }

    /**
     * #555 review: a trust change while a message is left (its decrypted copy closed) doesn't read it again, which
     * would decrypt it with nothing showing it (#1514); shown again, it reads afresh with the new trust.
     */
    @Test
    fun aMessageLeftIsNotReadAgainOnATrustChangeUntilShown() {
        val core = FakeMessageCore()
        val trust = SenderTrustChanges()
        val vm = messageViewModel(core = core, trust = trust)
        vm.onShown()
        vm.closeDecryptedAttachments(release = {}, delete = {})
        val before = core.gets.size
        trust.changed()
        assertEquals("not read while left", before, core.gets.size)
        vm.onShown()
        assertEquals("read again once shown", before + 1, core.gets.size)
    }

    /** #555 review: with no account id, "Always show images" says it couldn't, rather than doing nothing. */
    @Test
    fun trustingWithoutAnAccountSaysSo() =
        runTest {
            val core = FakeMessageCore().apply { offer = ImageTrustOffer("ana@example.org", "example.org") }
            val trust = SenderTrustChanges()
            val vm = messageViewModel(core = core, trust = trust)
            vm.trustImages(TrustKind.ADDRESS)
            assertEquals(MessageEffect.TrustFailed, vm.effects.first())
            assertEquals(0L, trust.version.value)
        }

    /** #555: a save that fails says so, and the message still asks. */
    @Test
    fun aFailedTrustSaysSoAndStillAsks() =
        runTest {
            val core =
                FakeMessageCore().apply {
                    accountId = ACCOUNT
                    offer = ImageTrustOffer("ana@example.org", "example.org")
                    trustFails = true
                }
            val trust = SenderTrustChanges()
            val vm = messageViewModel(core = core, trust = trust)
            vm.trustImages(TrustKind.ADDRESS)
            assertEquals(MessageEffect.TrustFailed, vm.effects.first())
            assertEquals(0L, trust.version.value)
            assertTrue(ready(vm).showRemoteBanner)
        }

    /**
     * #1407 review: the print's `cid:` images come from the parts read when Print was tapped, so they still answer
     * once the message is closed; a part left out for its size is read alone while the message is open.
     */
    @Test
    fun printInlinePartsOutliveTheOpenMessage() =
        runTest {
            val logo = InlinePart("image/png", byteArrayOf(1))
            val big = InlinePart("image/png", byteArrayOf(2))
            val core = FakeMessageCore()
            core.parts[ID] = mapOf("logo" to logo, "big" to null)
            core.large[ID] = mapOf("big" to big)
            val vm = messageViewModel(core)
            vm.print(LABELS)
            val print = vm.effects.first() as MessageEffect.Print
            assertEquals(big, vm.printInlinePart(print, "big"))
            vm.closeDecryptedAttachments(release = {}, delete = {})
            assertEquals(logo, vm.printInlinePart(print, "logo"))
            assertNull(vm.printInlinePart(print, "other"))
        }

    /**
     * #1612 QA: a conversation card scrolled away closes its images; back on screen, its new web view asks for them
     * before the message is read again, and is refused. Once read, the page loads again (same HTML) and they're
     * served. A card none was refused for keeps its page (#1612 self-review).
     */
    @Test
    fun aCardBackOnScreenLoadsItsPageAgainForImagesRefusedWhileClosed() =
        runTest {
            val png = InlinePart("image/png", byteArrayOf(1))
            val core = FakeMessageCore().apply { parts[ID] = mapOf("logo@example.org" to png) }
            val vm = messageViewModel(core)
            vm.onShown()
            assertEquals(png, vm.inlinePart("logo@example.org"))

            vm.closeDecryptedAttachments(release = {}, delete = {})
            vm.onShown(keepShown = true)
            assertEquals("nothing refused: the same page", 0, ready(vm).pageLoad)

            vm.closeDecryptedAttachments(release = {}, delete = {})
            assertNull(vm.inlinePart("logo@example.org"))
            vm.onShown(keepShown = true)

            assertEquals(1, ready(vm).pageLoad)
            assertEquals(png, vm.inlinePart("logo@example.org"))
            vm.onShown(keepShown = true)
            assertEquals("loaded again once", 1, ready(vm).pageLoad)
        }

    /**
     * #2220 review: a card loaded on a peek makes its first [MessageViewModel.onShown] then, so once it has left
     * (its images closed) and comes back, the next one reads it again and serves the images refused meanwhile.
     */
    @Test
    fun aCardLoadedOnAPeekReadsAgainOnItsReturn() =
        runTest {
            val png = InlinePart("image/png", byteArrayOf(1))
            val core = FakeMessageCore().apply { parts[ID] = mapOf("logo@example.org" to png) }
            val vm = messageViewModel(core, markWhenShown = true)
            assertFalse(vm.firstShowDone)
            vm.onShown(keepShown = true)
            assertTrue(vm.firstShowDone)

            vm.closeDecryptedAttachments(release = {}, delete = {})
            assertNull(vm.inlinePart("logo@example.org"))
            vm.onShown(keepShown = true)
            assertEquals(png, vm.inlinePart("logo@example.org"))
        }

    /**
     * #2220 self-review: a card that leaves while its read runs (it read once its header peeked in) closes the copy
     * that read opened once the read ends, so no decrypted copy stays open behind a card that's gone (#1514).
     */
    @Test
    fun aCardThatLeavesWhileItReadsClosesTheMessageWhenTheReadEnds() =
        runTest {
            val gate = CompletableDeferred<Unit>()
            val core = FakeMessageCore().apply { holdGet = gate }
            val vm = messageViewModel(core, markWhenShown = true)
            vm.onShown(keepShown = true)
            vm.closeDecryptedAttachments(release = { it() }, delete = {})
            assertEquals(listOf(ID), core.closed)

            fun closedNow() = synchronized(core.closed) { core.closed.toList() }

            gate.complete(Unit)
            // The close after the read runs on an IO thread, and Ready is set there after it (#2312): wait on each
            // event in real time (runTest skips virtual delays), so a regression fails with a timeout, never hangs.
            withContext(Dispatchers.Default) {
                val closedTwice = withTimeoutOrNull(10_000) { core.closedTwice.await() }
                assertNotNull("never closed again: ${closedNow()}", closedTwice)
                val ready = withTimeoutOrNull(10_000) { vm.state.first { it is MessageState.Ready } }
                assertNotNull("never Ready: ${vm.state.value}, closed ${closedNow()}", ready)
            }
            assertEquals("closed again once the read ended", listOf(ID, ID), closedNow())
        }

    /**
     * #2007: a card back on screen is read again while its page stays shown. A passing failure keeps that page, so
     * the card doesn't shrink to an error row under the finger; a message that's gone still says so.
     */
    @Test
    fun aCardKeptShownKeepsItsPageOnAPassingFailure() =
        runTest {
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            vm.onShown()
            val shown = ready(vm)

            for (kind in listOf(SyncErrorKind.STORAGE, SyncErrorKind.NETWORK, SyncErrorKind.BUSY)) {
                core.getFailure = kind
                vm.onShown(keepShown = true)
                assertEquals("$kind keeps the page", shown.message, ready(vm).message)
            }

            // #2137 review: a failure that doesn't pass shows, with its action, over a kept page.
            for (kind in listOf(
                SyncErrorKind.AUTH,
                SyncErrorKind.SIGN_IN_AGAIN,
                SyncErrorKind.FOLDER_RESET,
                SyncErrorKind.NOT_FOUND,
            )) {
                core.getFailure = null
                vm.onShown(keepShown = true)
                ready(vm)
                core.getFailure = kind
                vm.onShown(keepShown = true)
                assertEquals("$kind shows", MessageState.Failed(kind), vm.state.value)
            }

            core.getFailure = null
            vm.onShown(keepShown = true)
            ready(vm)
            core.rowDropped = true
            vm.onShown(keepShown = true)
            assertEquals(MessageState.Failed(SyncErrorKind.MESSAGE_GONE), vm.state.value)
        }

    /** #2137 review: followed to its moved copy, whose read then fails: the card says so, not the original's page. */
    @Test
    fun aCardKeptShownShowsAFailedReadOfItsMovedCopy() =
        runTest {
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            vm.onShown()
            ready(vm)

            core.downloaded = false
            core.fetchFailure = SyncErrorKind.MESSAGE_GONE
            core.movedTo = 77L
            core.copyGetFailure = SyncErrorKind.STORAGE
            vm.onShown(keepShown = true)
            assertEquals(MessageState.Failed(SyncErrorKind.STORAGE), vm.state.value)
        }

    /**
     * #2220: a conversation card loads once its header shows, but "On open" waits until it's on screen enough (#1383):
     * read with no mark, then marked once, however often the screen says so.
     */
    @Test
    fun aCardLoadedBeforeItIsSeenIsMarkedReadOnlyOnceShownEnough() =
        runTest {
            val core = FakeMessageCore()
            val settings = FakeAppSettings().apply { markRead.value = MarkReadMode.ON_OPEN }
            val vm = messageViewModel(core, settings, markWhenShown = true)
            assertTrue("loaded", vm.state.value is MessageState.Ready)
            assertFalse("not marked read while only its header shows", "markRead" in core.calls)
            assertFalse(ready(vm).message.isSeen)

            vm.onShownEnough()
            assertEquals(1, core.calls.count { it == "markRead" })
            assertTrue(ready(vm).message.isSeen)
            vm.onShownEnough()
            assertEquals("once", 1, core.calls.count { it == "markRead" })
        }

    /** #2220: a card on screen enough before its read ends is marked read as soon as the read ends, once. */
    @Test
    fun aCardSeenWhileItLoadsIsMarkedReadWhenTheReadEnds() =
        runTest {
            val gate = CompletableDeferred<Unit>()
            val core = FakeMessageCore().apply { holdGet = gate }
            val settings = FakeAppSettings().apply { markRead.value = MarkReadMode.ON_OPEN }
            val vm = messageViewModel(core, settings, markWhenShown = true)
            assertEquals(MessageState.Loading, vm.state.value)
            vm.onShownEnough()
            assertFalse("markRead" in core.calls)

            gate.complete(Unit)
            assertTrue(vm.state.value is MessageState.Ready)
            assertEquals(1, core.calls.count { it == "markRead" })
        }

    /** #2220: with "After 2 seconds" or "Never", a card on screen enough isn't marked read by being seen. */
    @Test
    fun aCardSeenIsNotMarkedReadInAnotherMode() =
        runTest {
            for (mode in listOf(MarkReadMode.AFTER_DELAY, MarkReadMode.MANUAL)) {
                val core = FakeMessageCore()
                val settings = FakeAppSettings().apply { markRead.value = mode }
                val vm = messageViewModel(core, settings, markWhenShown = true)
                vm.onShownEnough()
                assertFalse("$mode", "markRead" in core.calls)
            }
        }

    /**
     * #2225: a trusted sender's card loads once its header peeks in (#2220), but its remote images wait until it's on
     * screen enough, then load with the page loaded again. Without the fix they loaded on the peek.
     */
    @Test
    fun aTrustedSendersCardLoadsItsImagesOnlyOnceShownEnough() {
        val core = FakeMessageCore().apply { imagesAllowed = true }
        val vm = messageViewModel(core, markWhenShown = true)
        val peek = ready(vm)
        assertFalse("no remote images on a peek", peek.remoteShown)
        assertFalse("nor a Show images banner: the sender is trusted", peek.showRemoteBanner)

        vm.onShownEnough()
        val seen = ready(vm)
        assertTrue("seen: its images load", seen.remoteShown)
        assertEquals("the page loads again with them", peek.pageLoad + 1, seen.pageLoad)
        vm.onShownEnough()
        assertEquals("once", seen.pageLoad, ready(vm).pageLoad)
    }

    /** #2225: a trusted sender's card seen before its read ends shows its images at once, with no second page load. */
    @Test
    fun aTrustedSendersCardSeenWhileItLoadsShowsItsImagesAtOnce() =
        runTest {
            val gate = CompletableDeferred<Unit>()
            val core =
                FakeMessageCore().apply {
                    imagesAllowed = true
                    holdGet = gate
                }
            val vm = messageViewModel(core, markWhenShown = true)
            vm.onShownEnough()
            gate.complete(Unit)
            assertTrue(ready(vm).remoteShown)
            assertEquals(0, ready(vm).pageLoad)
        }

    /**
     * #2225 self-review: a card that was seen, left and peeks in again holds its images again until it's seen again;
     * a rotation keeps them.
     */
    @Test
    fun aTrustedSendersCardHoldsItsImagesAgainAfterItLeaves() {
        val core = FakeMessageCore().apply { imagesAllowed = true }
        val vm = messageViewModel(core, markWhenShown = true)
        vm.onShownEnough()
        vm.onHidden(leftForGood = false)
        assertTrue("a rotation keeps them", ready(vm).remoteShown)

        vm.onHidden(leftForGood = true)
        assertFalse("back on a peek: held", ready(vm).remoteShown)
        val peek = ready(vm).pageLoad
        vm.onShownEnough()
        assertTrue("seen again: they load", ready(vm).remoteShown)
        assertEquals(peek + 1, ready(vm).pageLoad)
    }

    /**
     * #2311: a card that failed shows only its error and Try again, so being on screen enough isn't it seen: once
     * Try again loads it, its trusted sender's images stay held and it stays unread until it's on screen enough again.
     * Without the fix it loaded with its images and was marked read.
     */
    @Test
    fun aFailedCardIsNotSeenUntilItsRetriedBodyIsShownEnough() =
        runTest {
            val core =
                FakeMessageCore().apply {
                    imagesAllowed = true
                    getFailure = SyncErrorKind.NETWORK
                }
            val settings = FakeAppSettings().apply { markRead.value = MarkReadMode.ON_OPEN }
            val vm = messageViewModel(core, settings, markWhenShown = true)
            assertEquals(MessageState.Failed(SyncErrorKind.NETWORK), vm.state.value)
            vm.onShownEnough()

            core.getFailure = null
            vm.load()
            assertFalse("not marked read", "markRead" in core.calls)
            assertFalse("its images held", ready(vm).remoteShown)

            vm.onShownEnough()
            assertEquals(1, core.calls.count { it == "markRead" })
            assertTrue("seen: its images load", ready(vm).remoteShown)
        }

    /**
     * #2311 review: a card on screen enough while it loads, whose load then fails, wasn't seen either: only its
     * header and then its error showed. Once Try again loads it, it stays unread with its images held until it's on
     * screen enough again. Without the fix the call made while it loaded counted, and the retry marked it read.
     */
    @Test
    fun aCardSeenWhileItLoadsIsNotSeenWhenTheLoadFails() =
        runTest {
            val gate = CompletableDeferred<Unit>()
            val core =
                FakeMessageCore().apply {
                    imagesAllowed = true
                    holdGet = gate
                    getFailure = SyncErrorKind.NETWORK
                }
            val settings = FakeAppSettings().apply { markRead.value = MarkReadMode.ON_OPEN }
            val vm = messageViewModel(core, settings, markWhenShown = true)
            assertEquals(MessageState.Loading, vm.state.value)
            vm.onShownEnough()
            gate.complete(Unit)
            assertEquals(MessageState.Failed(SyncErrorKind.NETWORK), vm.state.value)

            core.getFailure = null
            vm.load()
            assertFalse("not marked read", "markRead" in core.calls)
            assertFalse("its images held", ready(vm).remoteShown)

            vm.onShownEnough()
            assertEquals(1, core.calls.count { it == "markRead" })
            assertTrue("seen: its images load", ready(vm).remoteShown)
        }

    /**
     * #2311 self-review: a card seen, then failed on a read again, isn't seen any more: only its error showed. Marked
     * unread meanwhile, it peeks back in and reads again: it stays unread with its images held until it's on screen
     * enough again. Without the fix the earlier visit's seen counted, and the peek marked it read with its images.
     */
    @Test
    fun aCardSeenThenFailedIsNotSeenUntilShownEnoughAgain() =
        runTest {
            val core = FakeMessageCore().apply { imagesAllowed = true }
            val settings = FakeAppSettings().apply { markRead.value = MarkReadMode.ON_OPEN }
            val vm = messageViewModel(core, settings, markWhenShown = true)
            vm.onShown(keepShown = true)
            vm.onShownEnough()
            assertEquals(1, core.calls.count { it == "markRead" })

            core.getFailure = SyncErrorKind.NETWORK
            vm.reread()
            assertEquals(MessageState.Failed(SyncErrorKind.NETWORK), vm.state.value)

            // Marked unread meanwhile, for example from the list.
            core.seen = false
            core.getFailure = null
            vm.onShown(keepShown = true)
            assertEquals("not marked read again", 1, core.calls.count { it == "markRead" })
            assertFalse("its images held", ready(vm).remoteShown)

            vm.onShownEnough()
            assertEquals(2, core.calls.count { it == "markRead" })
            assertTrue("seen: its images load", ready(vm).remoteShown)
        }

    /**
     * #2311 review: a failed card that peeks back in reads again with its error row kept, never the screen-tall
     * loading placeholder, so the list doesn't jump; the error goes only once the body is there. Without the fix it
     * showed the loading state.
     */
    @Test
    fun aFailedCardReadAgainKeepsItsErrorUntilItLoads() =
        runTest {
            val core = FakeMessageCore().apply { getFailure = SyncErrorKind.NETWORK }
            val vm = messageViewModel(core, markWhenShown = true)
            vm.onShown(keepShown = true)
            assertEquals(MessageState.Failed(SyncErrorKind.NETWORK), vm.state.value)

            val gate = CompletableDeferred<Unit>()
            core.holdGet = gate
            core.getFailure = null
            vm.onShown(keepShown = true)
            assertEquals("the error kept while it reads", MessageState.Failed(SyncErrorKind.NETWORK), vm.state.value)
            gate.complete(Unit)
            assertTrue("loaded", vm.state.value is MessageState.Ready)
        }

    /** #2225: the full reader never holds a trusted sender's images, not even after it is left. */
    @Test
    fun theReaderNeverHoldsATrustedSendersImages() {
        val vm = messageViewModel(FakeMessageCore().apply { imagesAllowed = true })
        assertTrue(ready(vm).remoteShown)
        vm.onHidden(leftForGood = true)
        assertTrue(ready(vm).remoteShown)
    }

    /** #2225 self-review: a plain-text card from a trusted sender has no page to load again once it's seen. */
    @Test
    fun aTrustedSendersPlainCardIsNotLoadedAgainWhenSeen() {
        val vm = messageViewModel(FakeMessageCore(plain = true).apply { imagesAllowed = true }, markWhenShown = true)
        val peek = ready(vm).pageLoad
        vm.onShownEnough()
        assertEquals(peek, ready(vm).pageLoad)
    }

    /**
     * #2225 self-review: a refresh that ends after the card was seen keeps the page load the release asked for, so
     * the page doesn't load a third time, and its images stay shown.
     */
    @Test
    fun aRefreshEndingAfterTheCardIsSeenKeepsItsImages() =
        runTest {
            val core = FakeMessageCore().apply { imagesAllowed = true }
            val trust = SenderTrustChanges()
            val vm = messageViewModel(core = core, trust = trust, markWhenShown = true)
            val gate = CompletableDeferred<Unit>()
            core.holdGet = gate
            trust.changed()
            vm.onShownEnough()
            val seen = ready(vm).pageLoad
            gate.complete(Unit)
            assertTrue(ready(vm).remoteShown)
            assertEquals(seen, ready(vm).pageLoad)
        }

    /** #2225: the card's hold is only on a trusted sender's images: "Show images" on a peek still loads them. */
    @Test
    fun showImagesOnAPeekStillLoadsThem() {
        val vm = messageViewModel(FakeMessageCore(), markWhenShown = true)
        assertTrue(ready(vm).showRemoteBanner)
        vm.loadRemoteImages()
        assertTrue(ready(vm).remoteShown)
    }

    /** #2225: a trust change read while the card only peeks keeps its images held; seen, they load. */
    @Test
    fun aSenderTrustedWhileTheCardPeeksWaitsUntilItIsSeen() {
        val core = FakeMessageCore()
        val trust = SenderTrustChanges()
        val vm = messageViewModel(core = core, trust = trust, markWhenShown = true)
        core.imagesAllowed = true
        trust.changed()
        assertFalse(ready(vm).remoteShown)
        vm.onShownEnough()
        assertTrue(ready(vm).remoteShown)
    }

    /** #2137 self-review: a card shown again is read again, even when its page is kept through a passing failure. */
    @Test
    fun aKeptPageIsMarkedReadAgain() =
        runTest {
            val core = FakeMessageCore()
            val settings = FakeAppSettings().apply { markRead.value = MarkReadMode.ON_OPEN }
            val vm = messageViewModel(core, settings)
            vm.onShown()
            assertEquals(1, core.calls.count { it == "markRead" })

            // Marked unread in the list; the card scrolls back while the phone is busy.
            core.seen = false
            core.getFailure = SyncErrorKind.BUSY
            vm.onShown(keepShown = true)
            assertEquals(2, core.calls.count { it == "markRead" })
            assertTrue(ready(vm).message.isSeen)
        }

    /** #2137 review: a page kept through a passing failure still loads the images refused while it was closed. */
    @Test
    fun aKeptPageLoadsAgainForImagesRefusedWhileClosed() =
        runTest {
            val png = InlinePart("image/png", byteArrayOf(1))
            val core = FakeMessageCore().apply { parts[ID] = mapOf("logo@example.org" to png) }
            val vm = messageViewModel(core)
            vm.onShown()
            assertEquals(0, ready(vm).pageLoad)

            vm.closeDecryptedAttachments(release = {}, delete = {})
            assertNull(vm.inlinePart("logo@example.org"))
            core.getFailure = SyncErrorKind.BUSY
            vm.onShown(keepShown = true)
            assertEquals("kept, and loaded again", 1, ready(vm).pageLoad)
        }

    /** #2007 self-review: moved on the server, with the copy's body failing: the card says so, not the old page. */
    @Test
    fun aCardKeptShownShowsAFailedMovedCopy() =
        runTest {
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            vm.onShown()
            ready(vm)

            core.downloaded = false
            core.fetchFailure = SyncErrorKind.MESSAGE_GONE
            core.movedTo = 77L
            core.copyFailure = SyncErrorKind.NETWORK
            vm.onShown(keepShown = true)
            assertEquals(MessageState.Failed(SyncErrorKind.NETWORK), vm.state.value)
        }

    /**
     * #1407 review: once the message is closed, a part left out for its size isn't read alone: for an OpenPGP message
     * that would decrypt it again and keep it open with no view showing it (#1514).
     */
    @Test
    fun printReadsNoLeftOutPartOnceClosed() =
        runTest {
            val core = FakeMessageCore()
            core.parts[ID] = mapOf("big" to null)
            core.large[ID] = mapOf("big" to InlinePart("image/png", byteArrayOf(2)))
            val vm = messageViewModel(core)
            vm.print(LABELS)
            val print = vm.effects.first() as MessageEffect.Print
            vm.closeDecryptedAttachments(release = {}, delete = {})
            assertNull(vm.printInlinePart(print, "big"))
            assertTrue("nothing read alone after the close", core.singleReads.isEmpty())
        }

    /** #1407 review: when reading the parts failed, each image is read alone, but only while the message is open. */
    @Test
    fun printReadsEachImageAloneWhenThePartsReadFailed() =
        runTest {
            val logo = InlinePart("image/png", byteArrayOf(1))
            val core = FakeMessageCore()
            core.large[ID] = mapOf("logo" to logo)
            core.inlineFailure = SyncErrorKind.STORAGE
            val vm = messageViewModel(core)
            vm.print(LABELS)
            val print = vm.effects.first() as MessageEffect.Print
            assertNull(print.inlineParts)
            assertEquals(logo, vm.printInlinePart(print, "logo"))
            vm.closeDecryptedAttachments(release = {}, delete = {})
            assertNull(vm.printInlinePart(print, "logo"))
            assertEquals(listOf("logo"), core.singleReads.toList())
        }

    /** #1407 review: a Share or Print the core answers after the reader was left for good doesn't pop up later. */
    @Test
    fun aLateShareOrPrintAfterLeavingIsDropped() =
        runTest {
            val gate = CompletableDeferred<Unit>()
            val core = FakeMessageCore().apply { sharePrintGate = gate }
            val vm = messageViewModel(core)
            // Leaving frees Share, so Print takes a tap while Share's read is still out (one at a time, PR #1789).
            vm.share()
            vm.onHidden()
            vm.print(LABELS)
            vm.onHidden()
            core.shared = ShareText("Late", "late")
            core.printed = "<html>late</html>"
            gate.complete(Unit)
            // The next visit's taps work, and show their own answers, not the late ones.
            core.sharePrintGate = null
            core.shared = ShareText("Hi", "Hello")
            core.printed = "<html>next</html>"
            assertTrue(
                "nothing late was shown",
                vm.effects.items.value
                    .isEmpty(),
            )
            assertTrue("the late print read no images", core.inlineReads.isEmpty())
            vm.share()
            assertEquals(MessageEffect.Share("Hi", "Hello"), vm.effects.first())
            vm.backFromTheSheet()
            vm.print(LABELS)
            assertEquals("<html>next</html>", (vm.effects.first() as MessageEffect.Print).document)
        }

    /** #1407 review: leaving while the core reads frees Share and Print at once, so the next visit's tap works. */
    @Test
    fun leavingFreesShareAndPrintForTheNextVisit() =
        runTest {
            val gate = CompletableDeferred<Unit>()
            val core = FakeMessageCore().apply { sharePrintGate = gate }
            val vm = messageViewModel(core)
            vm.share()
            vm.onHidden()
            vm.print(LABELS)
            vm.onHidden()
            core.sharePrintGate = null
            vm.share()
            assertEquals(2, core.calls.count { it.startsWith("share(") })
            assertEquals(MessageEffect.Share("Hi", "Hello"), vm.effects.first())
            vm.backFromTheSheet()
            vm.print(LABELS)
            assertEquals(2, core.calls.count { it.startsWith("print(") })
            gate.complete(Unit)
        }

    /** #1407 review: a rotation keeps the message open, so a left-out image is still read alone for the print. */
    @Test
    fun printReadsALeftOutPartAfterARotation() =
        runTest {
            val big = InlinePart("image/png", byteArrayOf(2))
            val core = FakeMessageCore()
            core.parts[ID] = mapOf("big" to null)
            core.large[ID] = mapOf("big" to big)
            val vm = messageViewModel(core)
            vm.print(LABELS)
            val print = vm.effects.first() as MessageEffect.Print
            vm.onHidden(leftForGood = false)
            vm.closeDecryptedAttachments(keepOpened = true, release = {}, delete = {})
            vm.onShown()
            assertEquals(big, vm.printInlinePart(print, "big"))
        }

    /** #1407 review: a rotation isn't leaving: the answer still shows. */
    @Test
    fun aShareAnsweredAcrossARotationStillShows() =
        runTest {
            val gate = CompletableDeferred<Unit>()
            val core = FakeMessageCore().apply { sharePrintGate = gate }
            val vm = messageViewModel(core)
            vm.share()
            vm.onHidden(leftForGood = false)
            gate.complete(Unit)
            assertEquals(MessageEffect.Share("Hi", "Hello"), vm.effects.first())
        }

    /**
     * #1407 review: a second tap while the core reads opens no second sheet or print job, and no Print while Share
     * reads (or the reverse): one sheet at a time (#1407 QA, PR #1789).
     */
    @Test
    fun aSecondTapWhileBusyDoesNothing() =
        runTest {
            val gate = CompletableDeferred<Unit>()
            val core = FakeMessageCore().apply { sharePrintGate = gate }
            val vm = messageViewModel(core)
            vm.share()
            vm.share()
            vm.print(LABELS)
            vm.print(LABELS)
            assertEquals(1, core.calls.count { it.startsWith("share(") })
            assertEquals(0, core.calls.count { it.startsWith("print(") })
            gate.complete(Unit)
            assertEquals(MessageEffect.Share("Hi", "Hello"), vm.effects.first())
            // Back from the sheet: Print takes a tap, and Share waits for it.
            vm.backFromTheSheet()
            vm.print(LABELS)
            vm.share()
            assertEquals(1, core.calls.count { it.startsWith("print(") })
            assertEquals(1, core.calls.count { it.startsWith("share(") })
            vm.backFromThePrint(vm.effects.first() as MessageEffect.Print)
            vm.share()
            assertEquals(2, core.calls.count { it.startsWith("share(") })
        }

    /**
     * #1407 QA case 10: a second quick tap, landing after the core answered but while the sheet or print dialog
     * opens, makes no second request: one tap, one sheet, one Back. That holds for a tap on Print too, which sits under
     * Share in More and takes a quick second tap as the menu fades (PR #1789 QA: Print opened over the chooser). The
     * screen frees them when it's back in front.
     */
    @Test
    fun twoQuickTapsMakeOneRequest() =
        runTest {
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            vm.share()
            assertEquals(MessageEffect.Share("Hi", "Hello"), vm.effects.first())
            vm.share()
            vm.print(LABELS)
            assertEquals(1, core.calls.count { it.startsWith("share(") })
            assertEquals("no Print over the share sheet", 0, core.calls.count { it.startsWith("print(") })
            assertTrue(
                "no second sheet or dialog",
                vm.effects.items.value
                    .isEmpty(),
            )

            vm.backFromTheSheet()
            vm.print(LABELS)
            val print = vm.effects.first() as MessageEffect.Print
            vm.print(LABELS)
            vm.share()
            assertEquals(1, core.calls.count { it.startsWith("print(") })
            assertEquals("no share sheet over the print dialog", 1, core.calls.count { it.startsWith("share(") })
            assertTrue(
                vm.effects.items.value
                    .isEmpty(),
            )

            vm.backFromThePrint(print)
            vm.share()
            assertEquals(2, core.calls.count { it.startsWith("share(") })
        }

    /**
     * #1407 QA review: the screen coming back while the core still reads (a rotation, an unlock, back from Home), or
     * before the sheet it was handed has covered it, frees nothing: only a sheet it went behind does.
     */
    @Test
    fun comingBackFreesOnlyASheetTheScreenWentBehind() =
        runTest {
            val gate = CompletableDeferred<Unit>()
            val core = FakeMessageCore().apply { sharePrintGate = gate }
            val vm = messageViewModel(core)
            vm.share()
            vm.backFromTheSheet()
            vm.share()
            assertEquals("still reading", 1, core.calls.count { it.startsWith("share(") })
            gate.complete(Unit)
            assertEquals(MessageEffect.Share("Hi", "Hello"), vm.effects.first())
            // Handed to the screen, the sheet not up yet: a resume alone frees nothing.
            vm.onScreenResumed()
            vm.share()
            assertEquals(1, core.calls.count { it.startsWith("share(") })
            vm.backFromTheSheet()
            vm.share()
            assertEquals(2, core.calls.count { it.startsWith("share(") })
        }

    /**
     * #1833 item 1: Share asked for while the screen is already paused (multi-window, a system dialog) gets no further
     * pause, so the guard goes straight to away: the next resume frees it, and Share takes a tap again.
     */
    @Test
    fun aShareAnsweredWhileTheScreenIsPausedIsFreedByTheNextResume() =
        runTest {
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            vm.onScreenPaused()
            vm.share()
            assertEquals(MessageEffect.Share("Hi", "Hello"), vm.effects.first())
            vm.share()
            assertEquals("held until the screen is back", 1, core.calls.count { it.startsWith("share(") })
            vm.onScreenResumed()
            vm.share()
            assertEquals(2, core.calls.count { it.startsWith("share(") })
        }

    /**
     * #1833 item 2: a pause and resume while Print's page loads frees nothing, so a second tap starts no second job.
     * Once the dialog is asked for, the guard follows the screen again, and a failed start frees it at once.
     */
    @Test
    fun aPauseWhilePrintLoadsDoesNotFreeIt() =
        runTest {
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            vm.print(LABELS)
            val print = vm.effects.first() as MessageEffect.Print
            vm.backFromTheSheet()
            vm.print(LABELS)
            assertEquals("the page is still loading", 1, core.calls.count { it.startsWith("print(") })
            vm.printDialogOpened(print)
            vm.backFromTheSheet()
            vm.print(LABELS)
            assertEquals("the dialog came and went", 2, core.calls.count { it.startsWith("print(") })
            val second = vm.effects.first() as MessageEffect.Print
            vm.printNotStarted(second)
            vm.print(LABELS)
            assertEquals("a failed start frees it at once", 3, core.calls.count { it.startsWith("print(") })
        }

    /**
     * #1833 review: Home before the core answers. The answer lands while the screen is stopped, the sheet opens after
     * the start and resume, so the guard must still hold then: a second tap opens no second sheet.
     */
    @Test
    fun aShareAnsweredWhileStoppedStaysHeldThroughTheResume() =
        runTest {
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            vm.onScreenPaused()
            vm.onScreenStopped()
            vm.share()
            vm.onScreenStarted()
            vm.onScreenResumed()
            vm.share()
            assertEquals("still held until the chooser's own pause", 1, core.calls.count { it.startsWith("share(") })
            vm.backFromTheSheet()
            vm.share()
            assertEquals(2, core.calls.count { it.startsWith("share(") })
        }

    /**
     * #2908 item 4: Home before the core answers, then the system refuses the sheet: the refusal frees the guard at
     * once, so the next tap shares, and the resume that follows leaves it free.
     */
    @Test
    fun aShareAnsweredWhileStoppedThenRefusedFreesTheGuard() =
        runTest {
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            vm.onScreenPaused()
            vm.onScreenStopped()
            vm.share()
            vm.shareNotOpened()
            vm.share()
            assertEquals("free at once, not held for the resume", 2, core.calls.count { it.startsWith("share(") })
            vm.onScreenStarted()
            vm.onScreenResumed()
            vm.share()
            assertEquals("held again", 2, core.calls.count { it.startsWith("share(") })
            vm.shareNotOpened()
            vm.share()
            assertEquals(3, core.calls.count { it.startsWith("share(") })
        }

    /** #1833 item 2: a dialog asked for while the screen is paused goes straight to away: the next resume frees it. */
    @Test
    fun aPrintDialogOpenedWhilePausedIsFreedByTheNextResume() =
        runTest {
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            vm.print(LABELS)
            val print = vm.effects.first() as MessageEffect.Print
            vm.onScreenPaused()
            vm.printDialogOpened(print)
            vm.print(LABELS)
            assertEquals(1, core.calls.count { it.startsWith("print(") })
            vm.onScreenResumed()
            vm.print(LABELS)
            assertEquals(2, core.calls.count { it.startsWith("print(") })
        }

    /**
     * #1833 item 4: "Show images" tapped, its read not answered yet: Print uses the user's choice, in the core's call
     * and in the web view's effect.
     */
    @Test
    fun printUsesAnImageChoiceTheReaderHasNotShownYet() =
        runTest {
            val core = FakeMessageCore().apply { holdRemoteGet = CompletableDeferred() }
            val vm = messageViewModel(core)
            vm.loadRemoteImages()
            vm.print(LABELS)
            assertEquals("print($ID, remote=true)", core.calls.last())
            assertTrue((vm.effects.first() as MessageEffect.Print).allowRemote)
        }

    /** #1407 QA review: a sheet or print that couldn't open takes a tap again, on either action. */
    @Test
    fun aSheetThatCouldNotOpenFreesOnlyItsOwnAction() =
        runTest {
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            vm.share()
            vm.effects.first()
            vm.shareNotOpened()
            vm.print(LABELS)
            val print = vm.effects.first() as MessageEffect.Print
            vm.share()
            assertEquals("print held", 1, core.calls.count { it.startsWith("share(") })
            // Share's late failure frees nothing Print holds.
            vm.shareNotOpened()
            vm.share()
            assertEquals(1, core.calls.count { it.startsWith("share(") })
            vm.printNotStarted(print)
            vm.share()
            assertEquals(2, core.calls.count { it.startsWith("share(") })
            assertEquals(1, core.calls.count { it.startsWith("print(") })
        }

    /**
     * PR #1789 self-review: a print from a visit that was left, failing late, frees nothing the next visit's Print holds,
     * so no share sheet or second print opens over it.
     */
    @Test
    fun aLateFailedPrintFromALeftVisitKeepsTheNewHold() =
        runTest {
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            vm.print(LABELS)
            val old = vm.effects.first() as MessageEffect.Print
            vm.onHidden()
            val gate = CompletableDeferred<Unit>()
            core.sharePrintGate = gate
            vm.print(LABELS)
            vm.printNotStarted(old)
            vm.share()
            vm.print(LABELS)
            assertEquals(0, core.calls.count { it.startsWith("share(") })
            assertEquals(2, core.calls.count { it.startsWith("print(") })
            gate.complete(Unit)
        }

    /** #1407 review: a print whose page loads after the reader was left for good opens no dialog; a rotation does. */
    @Test
    fun aPrintIsNoLongerWantedOnceTheReaderIsLeft() =
        runTest {
            val vm = messageViewModel(FakeMessageCore())
            vm.print(LABELS)
            val print = vm.effects.first() as MessageEffect.Print
            vm.onHidden(leftForGood = false)
            vm.onShown()
            assertTrue(vm.printStillWanted(print))
            vm.onHidden()
            assertFalse(vm.printStillWanted(print))
        }

    /** #1407: nothing to share or print (body gone, or the core fails): nothing opens, nothing crashes. */
    @Test
    fun shareAndPrintDoNothingWithoutABody() =
        runTest {
            val core =
                FakeMessageCore().apply {
                    shared = null
                    printed = null
                }
            val vm = messageViewModel(core)
            vm.share()
            vm.print(LABELS)
            core.shared = ShareText("Hi", "Hello")
            core.printed = "<html>print</html>"
            core.sharePrintFailure = SyncErrorKind.STORAGE
            vm.share()
            vm.print(LABELS)
            assertTrue(
                vm.effects.items.value
                    .isEmpty(),
            )
        }

    @Test
    fun aMailLinkOpensComposeAtOnceEvenWithRecipientsItsTextDoesNotShow() =
        runTest {
            // #2273, the lead's decision on #2257: no preview or dialog for a mailto tap, even one adding hidden
            // recipients; Compose shows every one of them as an address chip before Send.
            val vm = messageViewModel(checker = warning(LinkWarning.UnsupportedScheme))
            val link = "mailto:ceo%40bank.example%2Cspy@evil.example?bcc=spy@evil.example"
            vm.onLinkTapped(link)
            assertNull(vm.linkPreview.value)
            assertEquals(MessageEffect.OpenLink(link), vm.effects.first())
        }

    @Test
    fun cancelOpensNothing() =
        runTest {
            val vm = messageViewModel()
            vm.onLinkTapped("https://example.com/a")
            vm.dismissLinkPreview()
            assertNull(vm.linkPreview.value)
            vm.openPreviewedLink()
            vm.onLinkTapped("mailto:a@example.org")
            // The only effect is the mailto, so nothing opened for the cancelled link.
            assertEquals(MessageEffect.OpenLink("mailto:a@example.org"), vm.effects.first())
        }

    @Test
    fun withTheSettingOffAMatchingLinkOpensAtOnceButAWarningStillAsks() =
        runTest {
            val off = FakeAppSettings(confirmLinks = false)
            val vm = messageViewModel(settings = off)
            vm.onLinkTapped("https://example.com/a")
            assertNull(vm.linkPreview.value)
            assertEquals(MessageEffect.OpenLink("https://example.com/a"), vm.effects.first())

            val warned = messageViewModel(settings = off, checker = warning(LinkWarning.IpAddress))
            warned.onLinkTapped("https://192.0.2.1/")
            assertEquals("https://192.0.2.1/", warned.linkPreview.value?.url)
        }

    @Test
    fun aLinkWhoseTextWasNotCheckedAlwaysAsks() =
        runTest {
            // #2270: the list was full, so the text couldn't be compared; the setting being off doesn't skip it.
            val off = FakeAppSettings(confirmLinks = false)
            val vm = messageViewModel(settings = off, checker = warning(LinkWarning.TextNotChecked))
            assertTrue(ready(vm).message.body is MessageBody.Html)
            vm.onLinkTapped("https://example.net/login")
            val preview = vm.linkPreview.value
            assertEquals("https://example.net/login", preview?.url)
            assertEquals(listOf(LinkWarning.TextNotChecked), preview?.check?.warnings)
            vm.dismissLinkPreview()
            vm.onLinkTapped("mailto:a@example.org")
            // The only effect is the mailto: the unchecked link never opened by itself.
            assertEquals(MessageEffect.OpenLink("mailto:a@example.org"), vm.effects.first())
        }

    @Test
    fun theCleanedLinkIsWhatIsShownAndOpened() =
        runTest {
            val vm = messageViewModel(cleaner = MarkingCleaner)
            vm.onLinkTapped("https://example.com/?utm_source=x")
            assertEquals("cleaned:https://example.com/?utm_source=x", vm.linkPreview.value?.url)
        }

    @Test
    fun plainTextLinksOnlyStopForAHiddenHost() =
        runTest {
            val core = FakeMessageCore(plain = true)
            val calm = messageViewModel(core, checker = warning(LinkWarning.Http))
            calm.onLinkTapped("http://example.com/")
            assertNull(calm.linkPreview.value)
            assertEquals(MessageEffect.OpenLink("http://example.com/"), calm.effects.first())

            val risky = messageViewModel(FakeMessageCore(plain = true), checker = warning(LinkWarning.UserInfo))
            risky.onLinkTapped("https://example.com@example.net/")
            assertEquals("https://example.com@example.net/", risky.linkPreview.value?.url)

            val lookalike =
                messageViewModel(FakeMessageCore(plain = true), checker = warning(LinkWarning.LookalikeHost))
            lookalike.onLinkTapped("https://xn--80ak6aa92e.com/")
            assertEquals("https://xn--80ak6aa92e.com/", lookalike.linkPreview.value?.url)
        }

    @Test
    fun aVeryLongPlainLinkStopsAtThePreviewAndNeverOpens() =
        runTest {
            // #3127: one tap on a 600,000-character link crashed the app (the binder refused the intent).
            val link = "https://example.org/" + "a".repeat(600_000)
            val vm = messageViewModel(FakeMessageCore(plain = true))
            ready(vm)
            vm.onLinkTapped(link)
            val preview = vm.linkPreview.value
            assertEquals(link, preview?.url)
            assertEquals(true, preview?.tooLong)
            vm.openPreviewedLink()
            assertNull(vm.linkPreview.value)
            vm.onLinkTapped("mailto:a@example.org")
            // The only effect is the mailto: the long link never opened.
            assertEquals(MessageEffect.OpenLink("mailto:a@example.org"), vm.effects.first())
        }

    @Test
    fun aVeryLongLinkStopsInHtmlWithTheSettingOffAndKeepsTheCoresWarnings() =
        runTest {
            val link = "https://example.org/" + "a".repeat(600_000)
            val html = messageViewModel(settings = FakeAppSettings(confirmLinks = false))
            assertTrue(ready(html).message.body is MessageBody.Html)
            html.onLinkTapped(link)
            assertEquals(true, html.linkPreview.value?.tooLong)

            val ip = "https://192.0.2.1/" + "a".repeat(600_000)
            val plainIp = messageViewModel(FakeMessageCore(plain = true), checker = warning(LinkWarning.IpAddress))
            ready(plainIp)
            plainIp.onLinkTapped(ip)
            val preview = plainIp.linkPreview.value
            assertEquals(true, preview?.tooLong)
            assertEquals(listOf(LinkWarning.IpAddress), preview?.check?.warnings)
        }

    @Test
    fun aLinkAtTheCapOpensAndOnePastItStops() =
        runTest {
            val base = "https://example.org/"
            val atCap = base + "a".repeat(MAX_WEB_LINK_CHARS - base.length)
            assertEquals(8_192, atCap.length)
            val vm = messageViewModel(FakeMessageCore(plain = true))
            ready(vm)
            vm.onLinkTapped(atCap)
            assertNull(vm.linkPreview.value)
            assertEquals(MessageEffect.OpenLink(atCap), vm.effects.first())

            val pastCap = atCap + "a"
            val other = messageViewModel(FakeMessageCore(plain = true))
            ready(other)
            other.onLinkTapped(pastCap)
            assertEquals(pastCap, other.linkPreview.value?.url)
            assertEquals(true, other.linkPreview.value?.tooLong)
        }

    @Test
    fun theCoreGetsTheTappedUrlTheCleanedUrlAndTheBodyLinks() =
        runTest {
            val seen = mutableListOf<Triple<String, String, List<LinkText>>>()
            val recording =
                LinkChecker { tapped, target, links ->
                    seen += Triple(tapped, target, links)
                    LinkCheck("example.net", "example.net", false, emptyList())
                }
            val vm = messageViewModel(cleaner = MarkingCleaner, checker = recording)
            ready(vm)
            vm.onLinkTapped("https://example.net/login")
            assertEquals(
                listOf(Triple("https://example.net/login", "cleaned:https://example.net/login", HTML_LINKS)),
                seen,
            )
        }

    @Test
    fun anUnsupportedLinkCanNeverOpen() =
        runTest {
            val vm = messageViewModel(checker = warning(LinkWarning.UnsupportedScheme))
            vm.onLinkTapped("https://example.com/")
            vm.openPreviewedLink()
            vm.onLinkTapped("mailto:a@example.org")
            assertEquals(MessageEffect.OpenLink("mailto:a@example.org"), vm.effects.first())
        }

    @Test
    fun archiveDeleteAndMoveLeaveAndMarkUnreadCloses() =
        runTest {
            // M4-15: leaving the folder hands over to "After deleting or moving"; mark unread just closes. One VM
            // each: a message leaves once (#1040 review).
            val leaving =
                listOf<(MessageViewModel) -> Unit>(
                    { it.archive(ACCOUNT) },
                    { it.delete(ACCOUNT) },
                    { it.moveTo(9) },
                )
            val core = FakeMessageCore()
            for (leave in leaving) {
                val vm = messageViewModel(core)
                leave(vm)
                assertEquals(MessageEffect.Left(ID), vm.effects.first())
            }
            val vm = messageViewModel(core)
            vm.markUnread()
            assertEquals(MessageEffect.Close, vm.effects.first())
            assertEquals(listOf(MessageAction.Archive to true, MessageAction.Delete to true), core.swiped)
            assertTrue(core.actions.containsAll(listOf(MessageAction.Move(9), MessageAction.MarkUnread)))
        }

    private val mailto = UnsubscribeMailto("unsub@example.net", "stop", null)

    @Test
    fun oneClickUnsubscribeSendsAndRemovesTheButton() =
        runTest {
            val info = UnsubscribeInfo("news@example.net", true, mailto, "https://example.net/u")
            val core = FakeMessageCore().apply { unsubscribe = info }
            val vm = messageViewModel(core)
            assertEquals(info, ready(vm).unsubscribe)
            assertFalse("nothing before the user confirms", core.calls.contains("oneClick"))
            vm.unsubscribe()
            assertEquals(MessageEffect.Unsubscribed(OneClickOutcome.Confirmed), vm.effects.first())
            assertTrue(core.calls.contains("oneClick"))
            assertNull(ready(vm).unsubscribe)
        }

    @Test
    fun aFailedOneClickFallsBackToTheOtherWays() =
        runTest {
            val info = UnsubscribeInfo("news@example.net", true, mailto, "https://example.net/u")
            val core =
                FakeMessageCore().apply {
                    unsubscribe = info
                    unsubscribeFailure = UnsubscribeFailure.Refused(500u)
                }
            val vm = messageViewModel(core)
            vm.unsubscribe()
            assertEquals(MessageEffect.Unsubscribed(OneClickOutcome.Refused(500), true), vm.effects.first())
            assertEquals(UnsubscribeMethod.EMAIL, unsubscribeMethod(ready(vm).unsubscribe!!))
            vm.unsubscribe()
            assertEquals(
                MessageEffect.ComposeUnsubscribe(ComposePrefill("unsub@example.net", "stop", "")),
                vm.effects.first(),
            )
        }

    /**
     * #3161: each way a one-click request ends, what the effect says and what the next tap does. A redirect isn't
     * a failure but isn't confirmed either, so the other ways stay; no connection and no answer try one-click again.
     */
    @Test
    fun eachOneClickOutcomeLeavesTheRightNextTap() =
        runTest {
            val info = UnsubscribeInfo("news@example.net", true, mailto, "https://example.net/u")
            val cases =
                listOf(
                    Triple(null, OneClickOutcome.Redirected, UnsubscribeMethod.EMAIL),
                    Triple(UnsubscribeFailure.Refused(404u), OneClickOutcome.Refused(404), UnsubscribeMethod.EMAIL),
                    Triple(UnsubscribeFailure.Certificate(), OneClickOutcome.Certificate, UnsubscribeMethod.EMAIL),
                    Triple(UnsubscribeFailure.Storage(), OneClickOutcome.Failed, UnsubscribeMethod.EMAIL),
                    Triple(UnsubscribeFailure.Network(), OneClickOutcome.Network, UnsubscribeMethod.ONE_CLICK),
                    Triple(UnsubscribeFailure.Timeout(), OneClickOutcome.Timeout, UnsubscribeMethod.ONE_CLICK),
                )
            for ((failure, outcome, next) in cases) {
                val core =
                    FakeMessageCore().apply {
                        unsubscribe = info
                        unsubscribeFailure = failure
                        oneClickResult = OneClickResult.REDIRECTED
                    }
                val vm = messageViewModel(core)
                vm.unsubscribe()
                // One-click kept: the next tap tries it again, so no other way is pointed to.
                val otherWay = next != UnsubscribeMethod.ONE_CLICK
                assertEquals("$outcome", MessageEffect.Unsubscribed(outcome, otherWay), vm.effects.first())
                assertEquals("$outcome", next, unsubscribeMethod(ready(vm).unsubscribe!!))
                assertFalse("$outcome", ready(vm).unsubscribing)
                vm.unsubscribe()
                if (next == UnsubscribeMethod.ONE_CLICK) {
                    vm.effects.first()
                    assertEquals("$outcome: tried again", 2, core.calls.count { it == "oneClick" })
                } else {
                    val compose = MessageEffect.ComposeUnsubscribe(ComposePrefill("unsub@example.net", "stop", ""))
                    assertEquals("$outcome", compose, vm.effects.first())
                    assertEquals("$outcome: not again", 1, core.calls.count { it == "oneClick" })
                }
            }
        }

    /**
     * #3181 review: no connection or no answer twice in a row drops one-click when the message has another way, so
     * a host that's gone for good doesn't keep the working email out of reach; a reload keeps it dropped.
     */
    @Test
    fun twoNetworkFailuresInARowFallBackToTheEmail() =
        runTest {
            val info = UnsubscribeInfo("news@example.net", true, mailto, "https://example.net/u")
            val core =
                FakeMessageCore().apply {
                    unsubscribe = info
                    unsubscribeFailure = UnsubscribeFailure.Network()
                }
            val vm = messageViewModel(core)
            ready(vm)
            vm.unsubscribe()
            assertEquals(MessageEffect.Unsubscribed(OneClickOutcome.Network, false), vm.effects.first())
            assertEquals(UnsubscribeMethod.ONE_CLICK, unsubscribeMethod(ready(vm).unsubscribe!!))
            core.unsubscribeFailure = UnsubscribeFailure.Timeout()
            vm.unsubscribe()
            assertEquals(MessageEffect.Unsubscribed(OneClickOutcome.Timeout, true), vm.effects.first())
            assertEquals(UnsubscribeMethod.EMAIL, unsubscribeMethod(ready(vm).unsubscribe!!))
            vm.load()
            assertEquals(UnsubscribeMethod.EMAIL, unsubscribeMethod(ready(vm).unsubscribe!!))
            vm.unsubscribe()
            assertEquals(
                MessageEffect.ComposeUnsubscribe(ComposePrefill("unsub@example.net", "stop", "")),
                vm.effects.first(),
            )
            assertEquals(2, core.calls.count { it == "oneClick" })
        }

    /**
     * #3181 self-review: a reload while the request runs doesn't lose the drop. The redirect ends while the screen
     * is loading; the reloaded options leave one-click out, and the notice points to the email.
     */
    @Test
    fun aReloadDuringTheRequestKeepsOneClickDropped() =
        runTest {
            val requestGate = CompletableDeferred<Unit>()
            val loadGate = CompletableDeferred<Unit>()
            val core =
                FakeMessageCore().apply {
                    unsubscribe = UnsubscribeInfo("news@example.net", true, mailto, null)
                    oneClickResult = OneClickResult.REDIRECTED
                    holdOneClick = requestGate
                }
            val vm = messageViewModel(core)
            ready(vm)
            vm.unsubscribe()
            core.holdGet = loadGate
            vm.load()
            requestGate.complete(Unit)
            assertEquals(MessageEffect.Unsubscribed(OneClickOutcome.Redirected, true), vm.effects.first())
            loadGate.complete(Unit)
            assertEquals(UnsubscribeMethod.EMAIL, unsubscribeMethod(ready(vm).unsubscribe!!))
        }

    /**
     * #3181 self-review: a drop is kept across a reload only when there is another way to use, and never for a
     * failure on this side (the message couldn't be read): a reload offers one-click again then, as before.
     */
    @Test
    fun aDropWithNothingToUseInsteadEndsWithAReload() =
        runTest {
            val cases =
                listOf(
                    UnsubscribeInfo("news@example.net", true, null, null) to UnsubscribeFailure.Refused(503u),
                    UnsubscribeInfo("news@example.net", true, mailto, null) to UnsubscribeFailure.Storage(),
                )
            for ((info, failure) in cases) {
                val core =
                    FakeMessageCore().apply {
                        unsubscribe = info
                        unsubscribeFailure = failure
                    }
                val vm = messageViewModel(core)
                ready(vm)
                vm.unsubscribe()
                vm.effects.first()
                assertFalse("$failure", ready(vm).unsubscribe!!.oneClick)
                vm.load()
                assertEquals("$failure", UnsubscribeMethod.ONE_CLICK, unsubscribeMethod(ready(vm).unsubscribe!!))
            }
        }

    /** #3181 review: with no other way, one-click is kept after any number of connection failures: nothing else. */
    @Test
    fun networkFailuresWithNoOtherWayKeepOneClick() =
        runTest {
            val core =
                FakeMessageCore().apply {
                    unsubscribe = UnsubscribeInfo("news@example.net", true, null, null)
                    unsubscribeFailure = UnsubscribeFailure.Network()
                }
            val vm = messageViewModel(core)
            ready(vm)
            repeat(3) {
                vm.unsubscribe()
                assertEquals(MessageEffect.Unsubscribed(OneClickOutcome.Network, false), vm.effects.first())
                assertEquals(UnsubscribeMethod.ONE_CLICK, unsubscribeMethod(ready(vm).unsubscribe!!))
            }
        }

    /** #3161: a redirect on a message with no other way says so: nothing to add about another way. */
    @Test
    fun aRedirectWithNoOtherWayLeavesNoButton() =
        runTest {
            val core =
                FakeMessageCore().apply {
                    unsubscribe = UnsubscribeInfo("news@example.net", true, null, null)
                    oneClickResult = OneClickResult.REDIRECTED
                }
            val vm = messageViewModel(core)
            vm.unsubscribe()
            assertEquals(MessageEffect.Unsubscribed(OneClickOutcome.Redirected, false), vm.effects.first())
            assertNull(unsubscribeMethod(ready(vm).unsubscribe!!))
        }

    /** #3162: an account that can't send has the sender's page used before an email; one that can, the email. */
    @Test
    fun anAccountThatCantSendUsesTheWebPage() =
        runTest {
            val both = UnsubscribeInfo("news@example.net", false, mailto, "https://example.net/u")
            assertEquals(UnsubscribeMethod.WEB, unsubscribeMethod(both, canEmail = false))
            assertEquals(UnsubscribeMethod.EMAIL, unsubscribeMethod(both, canEmail = true))
            // Only an email: prepared in compose as before.
            val emailOnly = both.copy(webUrl = null)
            assertEquals(UnsubscribeMethod.EMAIL, unsubscribeMethod(emailOnly, canEmail = false))
            // One-click still comes first.
            assertEquals(UnsubscribeMethod.ONE_CLICK, unsubscribeMethod(both.copy(oneClick = true), canEmail = false))
            val vm = messageViewModel(FakeMessageCore().apply { unsubscribe = both })
            ready(vm)
            vm.unsubscribe(canEmail = false)
            assertEquals(MessageEffect.OpenUnsubscribePage("https://example.net/u"), vm.effects.first())
        }

    /** #3162: once the unsubscribe email failed, the sender's page is used instead, also after a reload. */
    @Test
    fun aFailedEmailLeavesTheWebPage() =
        runTest {
            val core =
                FakeMessageCore().apply {
                    unsubscribe = UnsubscribeInfo("news@example.net", false, mailto, "https://example.net/u")
                }
            val vm = messageViewModel(core)
            assertEquals(UnsubscribeMethod.EMAIL, unsubscribeMethod(ready(vm).unsubscribe!!))
            vm.emailUnsubscribeFailed()
            assertEquals(UnsubscribeMethod.WEB, unsubscribeMethod(ready(vm).unsubscribe!!))
            vm.load()
            assertEquals(UnsubscribeMethod.WEB, unsubscribeMethod(ready(vm).unsubscribe!!))
            vm.unsubscribe()
            assertEquals(MessageEffect.OpenUnsubscribePage("https://example.net/u"), vm.effects.first())
        }

    /** #3162: with no web page, a failed email is offered again: there is no other way. */
    @Test
    fun aFailedEmailWithNoWebPageStays() =
        runTest {
            val info = UnsubscribeInfo("news@example.net", false, mailto, null)
            val vm = messageViewModel(FakeMessageCore().apply { unsubscribe = info })
            ready(vm)
            vm.emailUnsubscribeFailed()
            assertEquals(info, ready(vm).unsubscribe)
        }

    @Test
    fun theComposeFallbackStartsFromTheMessagesOwnAccount() =
        runTest {
            // Account 2's message, opened from a search of every account: the effect carries its account, so it
            // stays right even if the screen has reloaded by the time compose opens (#1785 review).
            val blank = UnsubscribeMailto("unsub@example.net", " ", null)
            val core =
                FakeMessageCore().apply {
                    accountId = 2L
                    unsubscribe = UnsubscribeInfo("news@example.net", false, blank, null)
                }
            val vm = messageViewModel(core)
            ready(vm)
            vm.unsubscribe()
            assertEquals(
                // A blank subject becomes "unsubscribe", as the one-tap Send does (#1089 review).
                MessageEffect.ComposeUnsubscribe(ComposePrefill("unsub@example.net", "unsubscribe", "", 2L)),
                vm.effects.first(),
            )
        }

    @Test
    fun webOnlyOpensThePage() =
        runTest {
            val core =
                FakeMessageCore().apply {
                    unsubscribe =
                        UnsubscribeInfo("n@example.net", false, null, "https://example.net/u")
                }
            val vm = messageViewModel(core)
            vm.unsubscribe()
            assertEquals(MessageEffect.OpenUnsubscribePage("https://example.net/u"), vm.effects.first())
            assertFalse(core.calls.contains("oneClick"))
        }

    @Test
    fun snoozeAndUnsnoozeCloseTheMessage() =
        runTest {
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            vm.snooze(1_800_000_000)
            assertEquals(MessageEffect.Close, vm.effects.first())
            vm.unsnooze()
            assertEquals(MessageEffect.Close, vm.effects.first())
            assertTrue(core.calls.containsAll(listOf("snooze(1800000000)", "unsnooze")))
        }

    /** #1426: a snooze or unsnooze sets the background wake for the next wake time, so it fires with the app closed. */
    @Test
    fun snoozeAndUnsnoozeRescheduleTheBackgroundWake() =
        runTest {
            // The schedule runs off the main thread: each one is read from here as it comes.
            val scheduled = Channel<Long?>(Channel.UNLIMITED)
            val snoozes = FakeSnoozes().apply { next = 1_800_000_600 }
            val waker = SnoozeWaker(snoozes, { emptyList() }, { scheduled.trySend(it) })
            val vm = messageViewModel(FakeMessageCore(), snoozeWakes = waker)
            vm.snooze(1_800_000_600)
            assertEquals(MessageEffect.Close, vm.effects.first())
            assertEquals(1_800_000_600L, scheduled.receive())
            snoozes.next = null
            vm.unsnooze()
            assertEquals(MessageEffect.Close, vm.effects.first())
            assertEquals(null, scheduled.receive())
            assertTrue(scheduled.tryReceive().isFailure)
        }

    @Test
    fun aFailedSnoozeReschedulesNothing() =
        runTest {
            var reschedules = 0
            val core = FakeMessageCore().apply { snoozeFailure = SnoozeFailure.NoMessageId() }
            val vm = messageViewModel(core, snoozeWakes = { reschedules++ })
            vm.snooze(1_800_000_000)
            assertEquals(MessageEffect.ActionRefused(ActionRefusal.CANNOT_SNOOZE), vm.effects.first())
            assertEquals(0, reschedules)
        }

    @Test
    fun aSnoozedMessageShowsItsWakeTime() =
        runTest {
            val info = SnoozeInfo(wakeAt = 1_800_000_000, deviceOnly = true, waking = false)
            val core = FakeMessageCore().apply { snoozeInfo = info }
            val vm = messageViewModel(core)
            assertEquals(info, ready(vm).snooze)
        }

    @Test
    fun aMessageWithoutMessageIdCantBeSnoozed() =
        runTest {
            val core = FakeMessageCore().apply { snoozeFailure = SnoozeFailure.NoMessageId() }
            val vm = messageViewModel(core)
            vm.snooze(1_800_000_000)
            assertEquals(MessageEffect.ActionRefused(ActionRefusal.CANNOT_SNOOZE), vm.effects.first())
            assertTrue(vm.state.value is MessageState.Ready)
        }

    /** #431: snoozing again while the message is coming back is refused; it then shows as waking. */
    @Test
    fun aWakingMessageCantBeSnoozedAgainYet() =
        runTest {
            val core = FakeMessageCore().apply { snoozeFailure = SnoozeFailure.Waking() }
            val vm = messageViewModel(core)
            core.snoozeInfo = SnoozeInfo(wakeAt = 1_800_000_000, deviceOnly = false, waking = true)
            vm.snooze(1_900_000_000)
            assertEquals(MessageEffect.ActionRefused(ActionRefusal.WAKING), vm.effects.first())
            assertEquals(true, ready(vm).snooze?.waking)
            // The wake lands: the change re-enables snoozing, with no timer.
            core.snoozeInfo = null
            core.events.emit(CoreEvent.MessagesChanged(folderId = 1L))
            assertEquals(null, ready(vm).snooze)
        }

    /** #431: when the wake takes the shown row with it, the screen closes rather than offer Snooze. */
    @Test
    fun aWokenMessageWhoseRowIsGoneCloses() =
        runTest {
            val core = FakeMessageCore()
            core.snoozeInfo = SnoozeInfo(wakeAt = 1_800_000_000, deviceOnly = false, waking = true)
            val vm = messageViewModel(core)
            assertEquals(true, ready(vm).snooze?.waking)
            core.snoozeInfoFailure = SnoozeFailure.NotFound()
            core.events.emit(CoreEvent.MessagesChanged(folderId = 1L))
            assertEquals(MessageEffect.Close, vm.effects.first())
        }

    // #1008: Archive and Delete from an open message offer Undo, as a swipe does.

    @Test
    fun archiveTakesTheHeldPathAndHandsItsUndoToTheList() =
        runTest {
            val core = FakeMessageCore()
            val handOff = UndoHandOff()
            val vm = messageViewModel(core, clock = UndoClock { 1_000L }, handOff = handOff)
            vm.archive(ACCOUNT)
            assertEquals(MessageEffect.Left(ID), vm.effects.first())
            assertEquals(listOf(MessageAction.Archive to true), core.swiped)
            assertTrue("not the plain path", core.actions.isEmpty())
            assertEquals(HandedUndo(UndoOffer(ID, SwipeAction.ARCHIVE, 1_000L), ACCOUNT), handOff.pending.value)
        }

    @Test
    fun deleteTakesTheHeldPathAndHandsItsUndoToTheList() =
        runTest {
            val core = FakeMessageCore()
            val handOff = UndoHandOff()
            val vm = messageViewModel(core, clock = UndoClock { 2_000L }, handOff = handOff)
            vm.delete(ACCOUNT)
            assertEquals(MessageEffect.Left(ID), vm.effects.first())
            assertEquals(listOf(MessageAction.Delete to true), core.swiped)
            assertEquals(HandedUndo(UndoOffer(ID, SwipeAction.DELETE, 2_000L), ACCOUNT), handOff.pending.value)
        }

    @Test
    fun archiveAndDeleteHandTheirUndoOverAsTheMessagesOwnAccount() =
        runTest {
            // #1068: a message of account 9, opened from a search of every account inside account 3's mailbox,
            // hands its Undo over as account 9's, as the conversation does (#839).
            for ((act, swipe) in listOf<Pair<(MessageViewModel) -> Unit, SwipeAction>>(
                { vm: MessageViewModel -> vm.archive(ACCOUNT) } to SwipeAction.ARCHIVE,
                { vm: MessageViewModel -> vm.delete(ACCOUNT) } to SwipeAction.DELETE,
            )) {
                val core = FakeMessageCore().apply { accountId = 9L }
                val handOff = UndoHandOff()
                val vm = messageViewModel(core, clock = UndoClock { 1_000L }, handOff = handOff)
                assertTrue(vm.state.value is MessageState.Ready)
                act(vm)
                assertEquals(MessageEffect.Left(ID), vm.effects.first())
                assertEquals("$swipe", HandedUndo(UndoOffer(ID, swipe, 1_000L), 9L), handOff.pending.value)
            }
        }

    @Test
    fun theUndoKeepsTheMessagesAccountWhenTheScreenReloadsMeanwhile() =
        runTest {
            // #1068 review: a reload while the archive runs leaves no message shown; the account was read before.
            val core = FakeMessageCore().apply { accountId = 9L }
            val handOff = UndoHandOff()
            val vm = messageViewModel(core, clock = UndoClock { 1_000L }, handOff = handOff)
            core.duringSwipe = {
                core.rowDropped = true
                vm.load()
            }
            vm.archive(ACCOUNT)
            assertEquals(MessageEffect.Left(ID), vm.effects.first())
            assertTrue("no message shown by then", vm.state.value !is MessageState.Ready)
            assertEquals(9L, handOff.pending.value?.accountId)
        }

    @Test
    fun aConfirmedDeleteThatIsNoLongerForGoodKeepsTheAccountWhenTheScreenReloadsMeanwhile() =
        runTest {
            // #1790 review: confirmed "Delete for good?", but a sync moved the message out of Trash, so it takes
            // the undoable path; a reload while the core is asked leaves no message shown by the time it hands the
            // Undo over. The account was read before.
            val core =
                FakeMessageCore().apply {
                    accountId = 9L
                    inTrash = true
                }
            val handOff = UndoHandOff()
            val vm = messageViewModel(core, clock = UndoClock { 1_000L }, handOff = handOff)
            vm.delete(ACCOUNT)
            assertEquals(ID, vm.confirmForGood.value)
            core.inTrash = false
            core.duringCount = {
                core.duringCount = {}
                core.rowDropped = true
                vm.load()
            }
            vm.deleteForGood(ID, ACCOUNT)
            assertEquals(MessageEffect.Left(ID), vm.effects.first())
            assertTrue("no message shown by then", vm.state.value !is MessageState.Ready)
            assertEquals(listOf(MessageAction.Delete to true), core.swiped)
            assertEquals(9L, handOff.pending.value?.accountId)
        }

    @Test
    fun aConfirmedDeleteKeepsTheAccountItWasAskedWithWhenTheScreenReloadedBeforeTheQuestion() =
        runTest {
            // #1790 self-review: a reload while Delete asks the core leaves no message shown by the time the
            // "Delete for good?" question is answered; a sync has moved the message out of Trash meanwhile, so the
            // yes takes the undoable path. The account read before the question is the one handed over.
            val core =
                FakeMessageCore().apply {
                    accountId = 9L
                    inTrash = true
                }
            val handOff = UndoHandOff()
            val vm = messageViewModel(core, clock = UndoClock { 1_000L }, handOff = handOff)
            core.duringCount = {
                core.duringCount = {}
                core.rowDropped = true
                vm.load()
            }
            vm.delete(ACCOUNT)
            assertEquals(ID, vm.confirmForGood.value)
            assertTrue("no message shown by then", vm.state.value !is MessageState.Ready)
            core.inTrash = false
            vm.deleteForGood(ID, ACCOUNT)
            assertEquals(MessageEffect.Left(ID), vm.effects.first())
            assertEquals(listOf(MessageAction.Delete to true), core.swiped)
            assertEquals(9L, handOff.pending.value?.accountId)
        }

    @Test
    fun aConfirmedDeleteKeepsTheAccountItWasAskedWithWhenTheScreenReloadsWhileTheQuestionShows() =
        runTest {
            // #1790 self-review: asked while account 9's message was shown; a reload while the question shows
            // leaves none shown by the yes, which hands the Undo over as account 9 still.
            val core =
                FakeMessageCore().apply {
                    accountId = 9L
                    inTrash = true
                }
            val handOff = UndoHandOff()
            val vm = messageViewModel(core, clock = UndoClock { 1_000L }, handOff = handOff)
            vm.delete(ACCOUNT)
            assertEquals(ID, vm.confirmForGood.value)
            core.rowDropped = true
            vm.load()
            assertTrue("no message shown", vm.state.value !is MessageState.Ready)
            core.inTrash = false
            vm.deleteForGood(ID, ACCOUNT)
            assertEquals(MessageEffect.Left(ID), vm.effects.first())
            assertEquals(9L, handOff.pending.value?.accountId)
        }

    @Test
    fun aConfirmedDeletePrefersTheShownMessagesAccountToTheScreensReadWhenItAsked() =
        runTest {
            // #1790 self-review: asked while no message was shown (so with the screen's account), answered once
            // account 9's message is shown again: account 9 wins.
            val core =
                FakeMessageCore().apply {
                    accountId = 9L
                    inTrash = true
                }
            val handOff = UndoHandOff()
            val vm = messageViewModel(core, clock = UndoClock { 1_000L }, handOff = handOff)
            core.rowDropped = true
            vm.load()
            assertTrue("no message shown", vm.state.value !is MessageState.Ready)
            vm.delete(ACCOUNT)
            assertEquals(ID, vm.confirmForGood.value)
            core.rowDropped = false
            vm.load()
            assertTrue("shown again", vm.state.value is MessageState.Ready)
            core.inTrash = false
            vm.deleteForGood(ID, ACCOUNT)
            assertEquals(MessageEffect.Left(ID), vm.effects.first())
            assertEquals(9L, handOff.pending.value?.accountId)
        }

    @Test
    fun deleteFromTrashAsksFirstAndCancelKeepsTheMessage() =
        runTest {
            // #1068: a Delete that would be for good asks first, as the list does; nothing is deleted until the
            // user confirms, and there is no Undo for it.
            val core = FakeMessageCore().apply { inTrash = true }
            val handOff = UndoHandOff()
            val vm = messageViewModel(core, handOff = handOff)
            vm.delete(ACCOUNT)
            assertEquals(ID, vm.confirmForGood.value)
            assertTrue("nothing deleted yet", core.actions.isEmpty() && core.swiped.isEmpty())
            // Cancel: the dialog just closes; the message stays, and Delete can be asked again.
            assertTrue(vm.state.value is MessageState.Ready)
            vm.delete(ACCOUNT)
            assertEquals(ID, vm.confirmForGood.value)
            // Confirmed: deleted for good through the plain path, with no offer.
            vm.deleteForGood(ID, ACCOUNT)
            assertEquals(MessageEffect.Left(ID), vm.effects.first())
            assertEquals(listOf(MessageAction.Delete), core.actions)
            assertTrue("not the held path", core.swiped.isEmpty())
            assertNull(handOff.pending.value)
            assertNull("the question is gone", vm.confirmForGood.value)
        }

    @Test
    fun blockingTheSenderLeavesAndHandsOneUndoToTheList() =
        runTest {
            val core = FakeMessageCore()
            val handOff = UndoHandOff()
            val vm = messageViewModel(core, clock = UndoClock { 1_000L }, handOff = handOff)
            vm.readBlockCandidates(detail(MessageBody.NotDownloaded))
            assertEquals(listOf(SENDER), vm.blockCandidates.value)
            assertEquals(listOf(ID), core.candidateReads.single().messageIds)
            vm.block(listOf(BLOCK_SENDER))
            // A second tap while leaving does nothing.
            vm.block(listOf(BLOCK_SENDER))
            assertEquals(MessageEffect.Left(ID), vm.effects.first())
            assertEquals(listOf(listOf(BLOCK_SENDER)), core.blockCalls)
            val blocked = BlockedUndo(blockApplied(), 1, BlockedSenderKind.ADDRESS, "ana@example.org")
            // As the sender's account, whichever list it goes back to.
            assertEquals(
                HandedUndo(UndoOffer(ID, SwipeAction.DELETE, 1_000L, blocked), 9L),
                handOff.pending.value,
            )
        }

    /** #3025 QA: a rotation or dark-mode switch reads the message again, and the open sheet closed with it. */
    @Test
    fun theBlockSheetStaysOpenOverARotation() =
        runTest {
            val core = FakeMessageCore()
            val saved = SavedStateHandle()
            val vm = messageViewModel(core, saved = saved)
            vm.onShown()
            vm.readBlockCandidates(ready(vm).message)
            vm.openBlockSheet()
            vm.onHidden(leftForGood = false)
            vm.onShown()
            assertTrue("open after it", vm.blockSheetOpen.value)
            // The senders are read again too: never empty meanwhile, or the sheet would close and open again.
            var meanwhile = emptyList<BlockCandidate>()
            core.duringCandidateRead = { meanwhile = vm.blockCandidates.value }
            vm.readBlockCandidates(ready(vm).message)
            assertEquals(listOf(SENDER), meanwhile)
            assertEquals(listOf(SENDER), vm.blockCandidates.value)
            assertTrue("kept with the saved state", messageViewModel(core, saved = saved).blockSheetOpen.value)
        }

    @Test
    fun theBlockSheetClosesWhenTheMessageIsLeftGoneOrBlocked() =
        runTest {
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            vm.onShown()
            vm.openBlockSheet()
            vm.onHidden(leftForGood = true)
            assertFalse("left", vm.blockSheetOpen.value)

            vm.openBlockSheet()
            vm.block(listOf(BLOCK_SENDER))
            assertFalse("blocked", vm.blockSheetOpen.value)

            vm.openBlockSheet()
            core.getFailure = SyncErrorKind.MESSAGE_GONE
            vm.onShown()
            assertTrue(vm.state.value is MessageState.Failed)
            assertFalse("gone", vm.blockSheetOpen.value)
        }

    @Test
    fun theBlockSheetClosesWhenItsSendersCannotBeReadAgain() =
        runTest {
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            vm.readBlockCandidates(ready(vm).message)
            vm.openBlockSheet()
            core.duringCandidateRead = { throw BlockFailure.Storage() }
            vm.readBlockCandidates(ready(vm).message)
            assertTrue(vm.blockCandidates.value.isEmpty())
            // Not left open unseen, to pop up at the next read.
            assertFalse(vm.blockSheetOpen.value)
        }

    @Test
    fun aFollowedMoveDropsTheOriginalsSenders() =
        runTest {
            val core = FakeMessageCore(downloaded = false)
            val vm = messageViewModel(core)
            vm.onShown()
            vm.readBlockCandidates(ready(vm).message)
            assertEquals(listOf(SENDER), vm.blockCandidates.value)
            // Moved on the server, its body dropped meanwhile: read again, as after a rotation, it opens the copy.
            core.downloaded = false
            core.fetchFailure = SyncErrorKind.MESSAGE_GONE
            core.movedTo = 8
            vm.onShown()
            assertEquals(8L, vm.shownId.value)
            assertTrue(vm.blockCandidates.value.isEmpty())
        }

    @Test
    fun anotherMessagesSendersAreNotOfferedWhileItsOwnAreRead() =
        runTest {
            // A followed move shows the copy, another id.
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            vm.readBlockCandidates(detail(MessageBody.NotDownloaded))
            var meanwhile = listOf(SENDER)
            core.duringCandidateRead = { meanwhile = vm.blockCandidates.value }
            vm.readBlockCandidates(detail(MessageBody.NotDownloaded).copy(id = 8))
            assertTrue(meanwhile.isEmpty())
        }

    @Test
    fun aRefusedBlockSaysWhyAndStays() =
        runTest {
            val core = FakeMessageCore().apply { blockFailure = BlockFailure.NoTrash() }
            val handOff = UndoHandOff()
            val vm = messageViewModel(core, handOff = handOff)
            vm.block(listOf(BLOCK_SENDER))
            assertEquals(MessageEffect.BlockRefused(R.string.block_sender_no_trash), vm.effects.first())
            assertNull(handOff.pending.value)
            // Not stuck: it can be tried again.
            vm.block(listOf(BLOCK_SENDER))
            assertEquals(2, core.blockCalls.size)
        }

    @Test
    fun aRefusedArchiveOrDeleteOffersNoUndo() =
        runTest {
            val failures =
                listOf(
                    ActionFailure.NoArchiveFolder(),
                    ActionFailure.AlreadyArchived(),
                    ActionFailure.Waking(),
                )
            for (failure in failures) {
                val core = FakeMessageCore().apply { actionFailure = failure }
                val handOff = UndoHandOff()
                val vm = messageViewModel(core, handOff = handOff)
                vm.archive(ACCOUNT)
                assertTrue(vm.effects.first() is MessageEffect.ActionRefused)
                vm.delete(ACCOUNT)
                assertTrue(vm.effects.first() is MessageEffect.ActionRefused)
                assertNull("no offer for $failure", handOff.pending.value)
            }
        }

    @Test
    fun aSecondDeleteWhileTheFirstIsOnItsWayIsIgnored() =
        runTest {
            // #1040 review: a repeated key or a double tap doesn't act on a message already leaving.
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            vm.delete(ACCOUNT)
            vm.delete(ACCOUNT)
            vm.archive(ACCOUNT)
            assertEquals(MessageEffect.Left(ID), vm.effects.first())
            assertEquals(listOf(MessageAction.Delete to true), core.swiped)
        }

    @Test
    fun aConfirmedDeleteThatIsRefusedSaysSoAndDeleteAsksAgain() =
        runTest {
            // #1088 self-review: a refusal releases the guard, so the message can be deleted again.
            val core = FakeMessageCore().apply { inTrash = true }
            val vm = messageViewModel(core)
            vm.delete(ACCOUNT)
            assertEquals(ID, vm.confirmForGood.value)
            core.actionFailure = ActionFailure.NotFound()
            vm.deleteForGood(ID, ACCOUNT)
            assertEquals(MessageEffect.ActionRefused(ActionRefusal.FAILED), vm.effects.first())
            core.actionFailure = null
            vm.delete(ACCOUNT)
            assertEquals(ID, vm.confirmForGood.value)
        }

    @Test
    fun aRefusedReCheckSaysSoAndDeleteAsksAgain() =
        runTest {
            // #1088 review: the re-check on Confirm can fail too; the guard is released.
            val core = FakeMessageCore().apply { inTrash = true }
            val vm = messageViewModel(core)
            vm.delete(ACCOUNT)
            core.countFailure = ActionFailure.NotFound()
            vm.deleteForGood(ID, ACCOUNT)
            assertEquals(MessageEffect.ActionRefused(ActionRefusal.FAILED), vm.effects.first())
            core.countFailure = null
            vm.delete(ACCOUNT)
            assertEquals(ID, vm.confirmForGood.value)
        }

    @Test
    fun leavingTheMessageDropsTheQuestion() =
        runTest {
            // #1088 review: it can't pop up at a later open.
            val core = FakeMessageCore().apply { inTrash = true }
            val vm = messageViewModel(core)
            vm.delete(ACCOUNT)
            assertEquals(ID, vm.confirmForGood.value)
            vm.onHidden()
            assertNull(vm.confirmForGood.value)
        }

    @Test
    fun leavingTheMessageForGoodDropsALinkNotOpenedYet() =
        runTest {
            // #1149 review: a link waiting behind a snackbar mustn't open by itself at a later open (#696).
            val vm = messageViewModel(FakeMessageCore())
            val refused = MessageEffect.ActionRefused(ActionRefusal.FAILED)
            vm.effects.post(refused)
            vm.effects.post(MessageEffect.OpenLink("https://example.com/"))
            vm.onHidden(leftForGood = false)
            assertEquals("a rotation keeps both", 2, vm.effects.items.value.size)
            vm.onHidden()
            assertEquals(
                listOf(refused),
                vm.effects.items.value
                    .map { it.value },
            )
        }

    @Test
    fun aConfirmForAnotherMessageOrNoLongerInTrashIsHandledSafely() =
        runTest {
            // #1088 self-review: a confirm for a message no longer shown does nothing; one no longer in Trash goes
            // to Trash with Undo instead of being deleted for good.
            val core = FakeMessageCore().apply { inTrash = true }
            val vm = messageViewModel(core)
            vm.deleteForGood(ID + 1, ACCOUNT)
            assertTrue(core.actions.isEmpty() && core.swiped.isEmpty())
            core.inTrash = false
            vm.deleteForGood(ID, ACCOUNT)
            assertEquals(MessageEffect.Left(ID), vm.effects.first())
            assertEquals(listOf(MessageAction.Delete to true), core.swiped)
            assertTrue("not for good", core.actions.isEmpty())
        }

    @Test
    fun aMessageShownAgainAfterLeavingCanBeArchivedAgain() =
        runTest {
            // #1040 review: the view model is kept per message; after Archive, Undo and opening it again, Archive
            // works again.
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            vm.onShown()
            vm.archive(ACCOUNT)
            assertEquals(MessageEffect.Left(ID), vm.effects.first())
            vm.onShown()
            vm.archive(ACCOUNT)
            assertEquals(MessageEffect.Left(ID), vm.effects.first())
            assertEquals(listOf(MessageAction.Archive to true, MessageAction.Archive to true), core.swiped)
        }

    @Test
    fun aMoveOrMarkUnreadWhileADeleteIsOnItsWayIsIgnored() =
        runTest {
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            vm.delete(ACCOUNT)
            vm.moveTo(9)
            vm.markUnread()
            assertEquals(MessageEffect.Left(ID), vm.effects.first())
            assertEquals(listOf(MessageAction.Delete to true), core.swiped)
            val other = core.actions.filter { it is MessageAction.Move || it == MessageAction.MarkUnread }
            assertTrue("no move or mark unread: $other", other.isEmpty())
        }

    @Test
    fun anUndoWindowAlreadySpentIsNotHandedOver() =
        runTest {
            // The clock moves past the window while the core works: nothing to undo by then.
            var now = 0L
            val clock =
                UndoClock {
                    val at = now
                    now += UNDO_WINDOW_MS + 1
                    at
                }
            val core = FakeMessageCore()
            val handOff = UndoHandOff()
            val vm = messageViewModel(core, clock = clock, handOff = handOff)
            vm.archive(ACCOUNT)
            assertEquals(MessageEffect.Left(ID), vm.effects.first())
            assertNull(handOff.pending.value)
        }

    @Test
    fun archiveWithoutAnArchiveFolderExplainsAndStaysOpen() =
        runTest {
            val core = FakeMessageCore().apply { actionFailure = ActionFailure.NoArchiveFolder() }
            val vm = messageViewModel(core)
            vm.archive(ACCOUNT)
            assertEquals(MessageEffect.ActionRefused(ActionRefusal.NO_ARCHIVE_FOLDER), vm.effects.first())
            assertTrue(vm.state.value is MessageState.Ready)
        }

    @Test
    fun quickColourTicksReachTheCoreInTheOrderTheyWereMade() =
        runTest {
            // #944 review: on then off at once; the first is slow. Without one-at-a-time, off lands first.
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            val slow = CompletableDeferred<Unit>()
            core.holdNext = slow
            vm.setColourFlag(ColourFlag.WORK, on = true)
            vm.setColourFlag(ColourFlag.WORK, on = false)
            slow.complete(Unit)
            runCurrent()
            val on = MessageAction.ColourFlag(ColourFlag.WORK, true)
            val off = MessageAction.ColourFlag(ColourFlag.WORK, false)
            assertEquals(listOf(on, off), core.actions)
            assertTrue(ready(vm).message.colourFlags.isEmpty())
        }

    @Test
    fun aRefusedColourGoesBackAloneAndAnotherMadeMeanwhileStays() =
        runTest {
            // #944 review: Work is refused after Later was ticked; only Work goes back.
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            val slow = CompletableDeferred<Unit>()
            core.holdNext = slow
            core.refuse = MessageAction.ColourFlag(ColourFlag.WORK, true)
            vm.setColourFlag(ColourFlag.WORK, on = true)
            vm.setColourFlag(ColourFlag.LATER, on = true)
            assertEquals(listOf(ColourFlag.WORK, ColourFlag.LATER), ready(vm).message.colourFlags)
            slow.complete(Unit)
            runCurrent()
            assertEquals(listOf(ColourFlag.LATER), ready(vm).message.colourFlags)
            assertEquals(listOf(MessageAction.ColourFlag(ColourFlag.LATER, true)), core.actions)
        }

    @Test
    fun flagShowsAtOnceAndIsUndoneWhenRefused() =
        runTest {
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            vm.toggleFlag()
            assertTrue(ready(vm).message.isFlagged)
            vm.toggleFlag()
            assertFalse(ready(vm).message.isFlagged)
            assertEquals(listOf(MessageAction.Flag, MessageAction.Unflag), core.actions)

            core.actionFailure = ActionFailure.NotFound()
            vm.toggleFlag()
            assertFalse(ready(vm).message.isFlagged)
            assertEquals(MessageEffect.ActionRefused(ActionRefusal.FAILED), vm.effects.first())
        }

    // M4-15: "Mark as read".

    @Test
    fun whenOpenedIsTheDefaultAndShowsTheMessageAsRead() =
        runTest {
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            assertTrue("markRead" in core.calls)
            assertTrue(ready(vm).message.isSeen)
        }

    @Test
    fun beforeTheSettingIsReadNoMarkReadModeIsAssumed() =
        runTest {
            // #654: markReadMode started as ON_OPEN, so anything acting before DataStore's first value followed
            // the default instead of the user's "Manually".
            val core = FakeMessageCore()
            val settings = GatedAppSettings().apply { stored.markRead.value = MarkReadMode.MANUAL }
            val vm = messageViewModel(core, settings)
            runCurrent()
            assertNull("not read yet", vm.markReadMode.value)
            assertFalse("not marked read", "markRead" in core.calls)

            settings.open()
            runCurrent()
            assertEquals(MarkReadMode.MANUAL, vm.markReadMode.value)
            assertFalse("still not marked read", "markRead" in core.calls)
            assertFalse(ready(vm).message.isSeen)
        }

    @Test
    fun openedBeforeTheSettingIsReadMarksReadOnceItSaysWhenOpened() =
        runTest {
            val core = FakeMessageCore()
            val settings = GatedAppSettings()
            val vm = messageViewModel(core, settings)
            runCurrent()
            assertFalse("waits for the setting", "markRead" in core.calls)
            settings.open()
            runCurrent()
            assertEquals(1, core.calls.count { it == "markRead" })
            assertTrue(ready(vm).message.isSeen)
        }

    @Test
    fun afterTwoSecondsLeavesAMessageClosedSoonerUnread() =
        runTest {
            val core = FakeMessageCore()
            val settings = FakeAppSettings().apply { markRead.value = MarkReadMode.AFTER_DELAY }
            val vm = messageViewModel(core, settings)
            assertFalse("not on open", "markRead" in core.calls)

            // The screen runs the delay while the message is shown; leaving cancels it.
            val shortVisit = launch { vm.markReadAfterDelay() }
            advanceTimeBy(1_999)
            runCurrent()
            shortVisit.cancel()
            assertFalse("left after 1.999 s", "markRead" in core.calls)
            assertFalse(ready(vm).message.isSeen)

            launch { vm.markReadAfterDelay() }
            advanceTimeBy(2_001)
            runCurrent()
            assertEquals(1, core.calls.count { it == "markRead" })
            assertTrue(ready(vm).message.isSeen)
        }

    @Test
    fun aMessageShownAgainIsReadAgainAndMarkedReadAgain() =
        runTest {
            // #372 QA: read once, swiped back to unread in the list, opened again. The kept view model still
            // said "read", so the toolbar offered "Mark as unread" at once and the delay never marked it.
            val core = FakeMessageCore()
            val settings = FakeAppSettings().apply { markRead.value = MarkReadMode.AFTER_DELAY }
            val vm = messageViewModel(core, settings)
            vm.onShown()
            launch { vm.markReadAfterDelay() }
            advanceTimeBy(2_001)
            runCurrent()
            assertTrue(ready(vm).message.isSeen)

            core.seen = false
            vm.onShown()
            runCurrent()
            assertFalse("read again from the core", ready(vm).message.isSeen)
            launch { vm.markReadAfterDelay() }
            advanceTimeBy(2_001)
            runCurrent()
            assertEquals(2, core.calls.count { it == "markRead" })
            assertTrue(ready(vm).message.isSeen)
        }

    @Test
    fun aMessageReopenedAfterMarkAsUnreadShowsUnreadAndCanBeMarkedReadAgain() =
        runTest {
            // #514 item 1: the view model is kept (keyed by message id), so a reopen used to keep "read".
            // #372's onShown reload covers it; this proves it for Mark as unread with MANUAL.
            val core = FakeMessageCore()
            val settings = FakeAppSettings().apply { markRead.value = MarkReadMode.MANUAL }
            val vm = messageViewModel(core, settings)
            vm.onShown()
            vm.markReadByHand()
            assertTrue(ready(vm).message.isSeen)
            vm.markUnread()
            runCurrent()
            assertEquals(listOf<MessageAction>(MessageAction.MarkUnread), core.actions)
            core.seen = false // What the core's Mark as unread does.

            vm.onShown()
            runCurrent()
            assertFalse("shown unread", ready(vm).message.isSeen)
            vm.markReadByHand()
            runCurrent()
            assertEquals(2, core.calls.count { it == "markRead" })
            assertTrue(ready(vm).message.isSeen)
        }

    @Test
    fun aCancelledMarkReadAllowsAnotherTry() =
        runTest {
            // #514 item 5: leaving while the delayed mark-read is running cancels it; a later try still marks.
            val core = FakeMessageCore()
            val settings = FakeAppSettings().apply { markRead.value = MarkReadMode.AFTER_DELAY }
            val vm = messageViewModel(core, settings)
            core.markReadGate = kotlinx.coroutines.CompletableDeferred()
            val timer = launch { vm.markReadAfterDelay() }
            advanceTimeBy(2_001)
            runCurrent()
            assertEquals(1, core.calls.count { it == "markRead" })
            timer.cancel()
            runCurrent()
            assertFalse(ready(vm).message.isSeen)

            core.markReadGate = null
            vm.markReadByHand()
            runCurrent()
            assertEquals(2, core.calls.count { it == "markRead" })
            assertTrue(ready(vm).message.isSeen)
        }

    @Test
    fun onlyByHandNeverMarksOnOpenButTheButtonDoes() =
        runTest {
            val core = FakeMessageCore()
            val settings = FakeAppSettings().apply { markRead.value = MarkReadMode.MANUAL }
            val vm = messageViewModel(core, settings)
            assertFalse("markRead" in core.calls)
            assertFalse(ready(vm).message.isSeen)

            vm.markReadByHand()
            assertTrue("markRead" in core.calls)
            assertTrue(ready(vm).message.isSeen)
        }

    @Test
    fun aFailedMarkReadKeepsTheMessageUnread() =
        runTest {
            val core = FakeMessageCore().apply { markReadFailure = SyncErrorKind.NETWORK }
            val settings = FakeAppSettings().apply { markRead.value = MarkReadMode.MANUAL }
            val vm = messageViewModel(core, settings)
            vm.markReadByHand()
            assertFalse(ready(vm).message.isSeen)
        }

    @Test
    fun aRefusedMoveStaysOnTheMessage() =
        runTest {
            val core = FakeMessageCore().apply { actionFailure = ActionFailure.NotFound() }
            val vm = messageViewModel(core)
            vm.archive(ACCOUNT)
            assertEquals(MessageEffect.ActionRefused(ActionRefusal.FAILED), vm.effects.first())
            assertTrue(vm.state.value is MessageState.Ready)
        }

    /** #504: moving, archiving or deleting a message coming back from snooze is refused as such. */
    @Test
    fun aWakingMessageCantBeMovedArchivedOrDeletedYet() =
        runTest {
            val core = FakeMessageCore().apply { actionFailure = ActionFailure.Waking() }
            val vm = messageViewModel(core)
            core.snoozeInfo = SnoozeInfo(wakeAt = 1_800_000_000, deviceOnly = false, waking = true)
            vm.archive(ACCOUNT)
            assertEquals(MessageEffect.ActionRefused(ActionRefusal.LEAVING_WHILE_WAKING), vm.effects.first())
            assertEquals("now shows as waking, so the screen disables them", true, ready(vm).snooze?.waking)
            vm.delete(ACCOUNT)
            assertEquals(MessageEffect.ActionRefused(ActionRefusal.LEAVING_WHILE_WAKING), vm.effects.first())
            vm.moveTo(9)
            assertEquals(MessageEffect.ActionRefused(ActionRefusal.LEAVING_WHILE_WAKING), vm.effects.first())
            assertTrue("still open", vm.state.value is MessageState.Ready)
        }

    @Test
    fun aLinkTappedBeforeTheSettingsAreReadFollowsTheStoredOnes() =
        runTest {
            // #696: cleaning and confirmation are both off, and the tap comes before DataStore's first value.
            // Before, the defaults (both on) applied: the link was cleaned and held for confirmation.
            val settings = GatedAppSettings(FakeAppSettings(cleanLinks = false, confirmLinks = false))
            val vm = messageViewModel(settings = settings, cleaner = MarkingCleaner)
            val link = "https://example.com/?utm_source=x"
            vm.onLinkTapped(link)
            settings.open()
            assertNull(vm.linkPreview.value)
            assertEquals(MessageEffect.OpenLink(link), vm.effects.first())
        }

    @Test
    fun aLinkTappedBeforeTheSettingsAreReadIsCleanedAndHeldWhenThoseAreStored() =
        runTest {
            val settings = GatedAppSettings(FakeAppSettings(cleanLinks = true, confirmLinks = true))
            val vm = messageViewModel(settings = settings, cleaner = MarkingCleaner)
            vm.onLinkTapped("https://example.com/?utm_source=x")
            assertNull("nothing decided before the settings are read", vm.linkPreview.value)
            settings.open()
            assertEquals("cleaned:https://example.com/?utm_source=x", vm.linkPreview.value?.url)
        }

    @Test
    fun aLinkTappedThenLeftBeforeTheSettingsAreReadNeverOpensLater() =
        runTest {
            // #933 review: tap during the cold-start read, then leave; the decision must not land later.
            val settings = GatedAppSettings(FakeAppSettings(cleanLinks = false, confirmLinks = true))
            val vm = messageViewModel(settings = settings)
            vm.onLinkTapped("https://example.com/a")
            vm.onHidden()
            settings.open()
            assertNull("no preview without a tap", vm.linkPreview.value)
            vm.onLinkTapped("mailto:a@example.org")
            // The only effect is this mailto: the dropped link sent nothing.
            assertEquals(MessageEffect.OpenLink("mailto:a@example.org"), vm.effects.first())
        }

    @Test
    fun onlyTheLatestOfSeveralWaitingTapsIsDecided() =
        runTest {
            val settings = GatedAppSettings(FakeAppSettings(cleanLinks = false, confirmLinks = true))
            val vm = messageViewModel(settings = settings)
            vm.onLinkTapped("https://example.com/first")
            vm.onLinkTapped("https://example.com/second")
            settings.open()
            assertEquals("https://example.com/second", vm.linkPreview.value?.url)
            vm.dismissLinkPreview()
            vm.onLinkTapped("mailto:a@example.org")
            assertEquals(MessageEffect.OpenLink("mailto:a@example.org"), vm.effects.first())
        }

    @Test
    fun decryptedAttachmentsAreDeletedWhenTheMessageCloses() =
        runTest {
            // #526: a decrypted part's file holds plaintext, so it never stays in the cache.
            val cache =
                kotlin.io.path
                    .createTempDirectory("attachments")
                    .toFile()
            try {
                val vm = messageViewModel()
                val plain = requireNotNull(vm.fileFor("2", cache))
                val decrypted = requireNotNull(vm.fileFor("pgp/2", cache))
                val folder = requireNotNull(decrypted.parentFile)
                assertEquals(cache, plain.parentFile)
                assertEquals(protectedAttachmentRoot(cache), folder.parentFile)
                assertTrue(decrypted.exists())

                vm.closeDecryptedAttachments { it.deleteRecursively() }
                assertFalse(folder.exists())
                assertTrue("an ordinary attachment keeps its 24 h", plain.exists())

                // Opened again (the view model outlives the screen): a new folder, closed in turn.
                val again = requireNotNull(vm.fileFor("pgp/2", cache))
                assertTrue(again.exists())
                vm.closeDecryptedAttachments { it.deleteRecursively() }
                assertFalse(again.exists())
            } finally {
                cache.deleteRecursively()
            }
        }

    @Test
    fun aSaveThatEndsAfterTheMessageClosedLeavesNoFile() =
        runTest {
            // #526 self-review: the blocking save can't be cancelled, so it can finish after the close.
            val cache =
                kotlin.io.path
                    .createTempDirectory("attachments")
                    .toFile()
            try {
                val core = FakeMessageCore()
                val vm = messageViewModel(core = core)
                core.duringSave = { vm.closeDecryptedAttachments { it.deleteRecursively() } }
                assertNull(vm.fileFor("pgp/2", cache))
                assertEquals(emptyList<java.io.File>(), protectedAttachmentRoot(cache).listFiles()?.toList().orEmpty())
            } finally {
                cache.deleteRecursively()
            }
        }

    @Test
    fun leavingTheMessageDropsTheCoresDecryptedCopyOffTheMainThread() =
        runTest {
            // #1514: the core keeps a decrypted message while it's read; leaving the screen drops it.
            val core = FakeMessageCore()
            val vm = messageViewModel(core = core)
            val released = mutableListOf<() -> Unit>()
            vm.closeDecryptedAttachments(release = { released += it }) { it.deleteRecursively() }
            assertEquals("not on the calling thread", emptyList<Long>(), core.closed)
            released.forEach { it() }
            assertEquals(listOf(ID), core.closed)
            // With nothing decrypted on disk, closing again still tells the core (a rotation, then a back).
            vm.closeDecryptedAttachments(release = { it() }) { it.deleteRecursively() }
            assertEquals(listOf(ID, ID), core.closed)
            // A rotation keeps it: the new screen reads the message again at once.
            vm.closeDecryptedAttachments(keepOpened = true, release = { it() }) { it.deleteRecursively() }
            assertEquals(listOf(ID, ID), core.closed)
        }

    @Test
    fun closingOneCopyOfAMessageKeepsTheOthersDecryptedFiles() =
        runTest {
            val cache =
                kotlin.io.path
                    .createTempDirectory("attachments")
                    .toFile()
            try {
                val first = messageViewModel()
                val second = messageViewModel()
                val kept = requireNotNull(second.fileFor("pgp/2", cache))
                requireNotNull(first.fileFor("pgp/2", cache))
                first.closeDecryptedAttachments { it.deleteRecursively() }
                assertTrue(kept.exists())
            } finally {
                cache.deleteRecursively()
            }
        }

    private fun attachment(
        name: String = "update.apk.",
        partId: String = "2",
    ) = AttachmentInfo(name = name, mimeType = "application/octet-stream", size = 2uL, partId = partId)

    private fun openedFiles(vm: MessageViewModel) =
        vm.effects.items.value
            .map { it.value }
            .filterIsInstance<MessageEffect.OpenAttachment>()
            .map { it.file }

    private fun withCache(block: (java.io.File) -> Unit) {
        val cache =
            kotlin.io.path
                .createTempDirectory("attachments")
                .toFile()
        try {
            block(cache)
        } finally {
            cache.deleteRecursively()
        }
    }

    @Test
    fun anAttachmentTheCoreDoesNotQuestionIsOpenedAtOnce() =
        withCache { cache ->
            val vm = messageViewModel(core = FakeMessageCore().apply { asksFirst = { _, _, _ -> false } })
            vm.openAttachment(attachment(name = "report.pdf"), cache)
            assertNull(vm.pendingOpen.value)
            assertEquals(1, openedFiles(vm).size)
            assertTrue(openedFiles(vm).single().exists())
        }

    @Test
    fun anAttachmentTheCoreQuestionsWaitsForTheDialogAndKeepsItsFile() =
        withCache { cache ->
            // The check gets the sender's name, the saved name and the type (#1258, #1264).
            val seen = mutableListOf<Triple<String, String, String>>()
            val core =
                FakeMessageCore().apply {
                    asksFirst = { name, saved, type ->
                        seen += Triple(name, saved, type)
                        true
                    }
                }
            val vm = messageViewModel(core = core)
            vm.openAttachment(attachment(), cache)
            val pending = requireNotNull(vm.pendingOpen.value)
            assertEquals(listOf(Triple("update.apk.", pending.file.name, "application/octet-stream")), seen)
            assertEquals("update.apk.", pending.senderName)
            assertTrue(pending.file.exists())
            assertEquals("no open before the user says so", emptyList<java.io.File>(), openedFiles(vm))
            // A rotation keeps the same view model: the dialog's state is the same one.
            assertEquals(pending, vm.pendingOpen.value)
        }

    @Test
    fun cancellingTheDialogDeletesTheCopy() =
        withCache { cache ->
            val vm = messageViewModel(core = FakeMessageCore().apply { asksFirst = { _, _, _ -> true } })
            vm.openAttachment(attachment(), cache)
            val file = requireNotNull(vm.pendingOpen.value).file
            vm.cancelOpen { it.delete() }
            assertNull(vm.pendingOpen.value)
            assertFalse(file.exists())
            assertEquals(emptyList<java.io.File>(), openedFiles(vm))
            // A second cancel does nothing.
            vm.cancelOpen { error("nothing to delete") }
        }

    @Test
    fun openingFromTheDialogKeepsTheCopyForTheOtherApp() =
        withCache { cache ->
            val vm = messageViewModel(core = FakeMessageCore().apply { asksFirst = { _, _, _ -> true } })
            vm.openAttachment(attachment(), cache)
            val file = requireNotNull(vm.pendingOpen.value).file
            vm.confirmOpen()
            assertNull(vm.pendingOpen.value)
            assertTrue(file.exists())
            assertEquals(listOf(file), openedFiles(vm))
        }

    @Test
    fun aSecondTapDuringTheSaveOrWhileTheDialogShowsIsIgnored() =
        withCache { cache ->
            val core = FakeMessageCore().apply { asksFirst = { _, _, _ -> true } }
            val vm = messageViewModel(core = core)
            // A tap on another attachment while the first is still being saved.
            core.duringSave = {
                core.duringSave = {}
                vm.openAttachment(attachment(name = "other.apk", partId = "3"), cache)
            }
            vm.openAttachment(attachment(), cache)
            val pending = requireNotNull(vm.pendingOpen.value)
            // And one while the dialog shows.
            vm.openAttachment(attachment(name = "third.apk", partId = "4"), cache)
            assertEquals(pending, vm.pendingOpen.value)
            assertEquals("one file written", listOf(pending.file.name), cache.listFiles()?.map { it.name }.orEmpty())
        }

    @Test
    fun leavingForGoodDropsTheDialogButARotationKeepsIt() =
        withCache { cache ->
            val vm = messageViewModel(core = FakeMessageCore().apply { asksFirst = { _, _, _ -> true } })
            vm.openAttachment(attachment(), cache)
            val pending = requireNotNull(vm.pendingOpen.value)
            vm.onHidden(leftForGood = false)
            assertEquals("a rotation keeps it", pending, vm.pendingOpen.value)
            vm.onHidden()
            assertNull("back from compose, no dialog", vm.pendingOpen.value)
            assertEquals(emptyList<java.io.File>(), openedFiles(vm))
        }

    @Test
    fun aSaveThatEndsAfterTheScreenWasLeftOpensNothingAndDoesntLockTheNextTap() =
        withCache { cache ->
            for (asks in listOf(true, false)) {
                val core = FakeMessageCore().apply { asksFirst = { _, _, _ -> asks } }
                val vm = messageViewModel(core = core)
                core.duringSave = {
                    core.duringSave = {}
                    vm.onHidden()
                }
                vm.openAttachment(attachment(), cache)
                assertNull(vm.pendingOpen.value)
                assertEquals(emptyList<java.io.File>(), openedFiles(vm))
                // Not locked: the next tap works. It saves into another folder: the late copy is deleted on a thread,
                // and Windows refuses to open a file whose delete is still pending (#2003).
                vm.openAttachment(attachment(), java.io.File(cache, "next-$asks"))
                assertTrue(vm.pendingOpen.value != null || openedFiles(vm).isNotEmpty())
            }
        }

    @Test
    fun aDialogForADecryptedFileGoesWhenTheFolderIsClosed() =
        withCache { cache ->
            // The screen closes the decrypted folder on a rotation too (#1547 review): no dialog for a deleted file.
            val vm = messageViewModel(core = FakeMessageCore().apply { asksFirst = { _, _, _ -> true } })
            vm.openAttachment(attachment(partId = "pgp/2"), cache)
            val file = requireNotNull(vm.pendingOpen.value).file
            vm.closeDecryptedAttachments { it.deleteRecursively() }
            assertNull(vm.pendingOpen.value)
            assertFalse(file.exists())
            // An ordinary attachment's dialog stays through a close.
            vm.openAttachment(attachment(), cache)
            val plain = requireNotNull(vm.pendingOpen.value)
            vm.closeDecryptedAttachments { it.deleteRecursively() }
            assertEquals(plain, vm.pendingOpen.value)
        }

    @Test
    fun aWaitingOpenOfADecryptedFileGoesWhenTheFolderIsClosed() =
        withCache { cache ->
            // #2137 review: an open posted while the screen was stopped waits; a rotation deletes its file, so the
            // open goes with it. An ordinary attachment's open stays.
            val vm = messageViewModel(core = FakeMessageCore())
            vm.openAttachment(attachment(partId = "pgp/2"), cache)
            assertEquals(1, openedFiles(vm).size)
            vm.closeDecryptedAttachments(keepOpened = true, release = {}) { it.deleteRecursively() }
            assertTrue(openedFiles(vm).isEmpty())

            vm.openAttachment(attachment(), cache)
            vm.closeDecryptedAttachments(keepOpened = true, release = {}) { it.deleteRecursively() }
            assertEquals(1, openedFiles(vm).size)
        }

    @Test
    fun aRotationWhileADecryptedFileSavesStillOpensIt() =
        withCache { cache ->
            // #2009 self-review: a rotation moves the decrypted folder; the save that ended in the old one is redone.
            val core = FakeMessageCore()
            val vm = messageViewModel(core = core)
            core.duringSave = {
                core.duringSave = {}
                vm.onHidden(leftForGood = false)
                vm.closeDecryptedAttachments(keepOpened = true, release = {}) { it.deleteRecursively() }
            }
            vm.openAttachment(attachment(partId = "pgp/2"), cache)
            // The old folder is deleted on the IO dispatcher, so the second save ends on another thread.
            val deadline = System.nanoTime() + 10_000_000_000
            while (vm.effects.items.value
                    .isEmpty()
            ) {
                assertTrue("the open never ended", System.nanoTime() < deadline)
                Thread.sleep(1)
            }
            val opened = openedFiles(vm)
            assertEquals(1, opened.size)
            assertTrue(opened.single().exists())
            assertFalse(
                vm.effects.items.value
                    .any { it.value == MessageEffect.AttachmentCantOpen },
            )
        }

    @Test
    fun anAttachmentThatCantBeSavedSaysSo() =
        withCache { cache ->
            val core = FakeMessageCore()
            core.duringSave = { throw AttachmentFailure.NotFound() }
            val vm = messageViewModel(core = core)
            vm.openAttachment(attachment(), cache)
            assertNull(vm.pendingOpen.value)
            assertEquals(
                listOf<MessageEffect>(MessageEffect.AttachmentCantOpen),
                vm.effects.items.value
                    .map { it.value },
            )
            // The failed tap left nothing locked: the next one works.
            core.duringSave = {}
            vm.openAttachment(attachment(), cache)
            assertTrue(vm.pendingOpen.value != null || openedFiles(vm).isNotEmpty())
        }

    /** A fake core whose saves throw [failure] for the first [times] of them, counting every save (#2764). */
    private fun lockedCore(
        times: Int = Int.MAX_VALUE,
        failure: () -> Exception = { AttachmentFailure.AuthenticationRequired() },
    ): Pair<FakeMessageCore, AtomicInteger> {
        val saves = AtomicInteger()
        val core = FakeMessageCore()
        core.duringSave = { if (saves.incrementAndGet() <= times) throw failure() }
        return core to saves
    }

    private fun effectsOf(vm: MessageViewModel) =
        vm.effects.items.value
            .map { it.value }

    @Test
    fun anAttachmentNeedingTheScreenLockAsksOnceAndRetriesAfterTheUnlock() =
        withCache { cache ->
            val (core, saves) = lockedCore(times = 1)
            val vm = messageViewModel(core = core)
            vm.openAttachment(attachment(name = "report.pdf", partId = "pgp/2"), cache)
            val request = requireNotNull(vm.unlock.value)
            assertTrue(request.purpose is UnlockPurpose.Open)
            // A double tap while the prompt is up asks nothing more and saves nothing more.
            vm.openAttachment(attachment(name = "report.pdf", partId = "pgp/2"), cache)
            assertEquals(request, vm.unlock.value)
            assertEquals(1, saves.get())
            vm.unlockDone(request.seq, ok = true)
            assertNull(vm.unlock.value)
            assertEquals(2, saves.get())
            assertEquals(1, openedFiles(vm).size)
            assertFalse(MessageEffect.AttachmentCantOpen in effectsOf(vm))
        }

    @Test
    fun aSecondNeedForTheScreenLockSaysSoWithoutAnotherPrompt() =
        withCache { cache ->
            val (core, saves) = lockedCore()
            val vm = messageViewModel(core = core)
            vm.openAttachment(attachment(partId = "pgp/2"), cache)
            vm.unlockDone(requireNotNull(vm.unlock.value).seq, ok = true)
            assertNull("one prompt, one retry", vm.unlock.value)
            assertEquals(2, saves.get())
            assertEquals(listOf<MessageEffect>(MessageEffect.StillLocked), effectsOf(vm))
        }

    @Test
    fun anAttachmentNeedingTheLockWhileAnotherPromptIsUpSaysSoAndFreesTheNextTap() =
        withCache { cache ->
            val core = FakeMessageCore()
            val vm = messageViewModel(core = core)
            // The body's Unlock came up while the attachment saved (#2764 review).
            core.duringSave = {
                core.duringSave = {}
                vm.unlockBody()
                throw AttachmentFailure.AuthenticationRequired()
            }
            vm.openAttachment(attachment(partId = "pgp/2"), cache)
            assertEquals(UnlockPurpose.Body, vm.unlock.value?.purpose)
            assertEquals(listOf<MessageEffect>(MessageEffect.AttachmentNeedsUnlock), effectsOf(vm))
            vm.unlockDone(requireNotNull(vm.unlock.value).seq, ok = false)
            vm.openAttachment(attachment(partId = "pgp/2"), cache)
            assertEquals("the guard was freed", 1, openedFiles(vm).size)
        }

    @Test
    fun aRecreatedScreenListensForTheShownPromptInsteadOfPromptingAgain() =
        withCache { cache ->
            val (core, _) = lockedCore()
            val vm = messageViewModel(core = core)
            vm.openAttachment(attachment(partId = "pgp/2"), cache)
            val seq = requireNotNull(vm.unlock.value).seq
            assertTrue(vm.firstShow(seq))
            assertFalse("a rotation", vm.firstShow(seq))
            vm.unlockDone(seq, ok = false)
            vm.openAttachment(attachment(partId = "pgp/2"), cache)
            assertTrue("a new request is shown", vm.firstShow(requireNotNull(vm.unlock.value).seq))
        }

    @Test
    fun aBodyStillLockedAfterTheUnlockSaysToUseThePin() {
        val core = FakeMessageCore()
        core.crypto =
            app.mailcrane.core.CryptoStatus(
                app.mailcrane.core.CryptoEncryption.CannotDecrypt(
                    app.mailcrane.core.CannotDecryptReason.AUTHENTICATION_REQUIRED,
                ),
                app.mailcrane.core.CryptoSignature.None,
                app.mailcrane.core.CryptoCoverage.WHOLE,
            )
        val vm = messageViewModel(core = core)
        vm.unlockBody()
        vm.unlockDone(requireNotNull(vm.unlock.value).seq, ok = true)
        assertEquals(listOf<MessageEffect>(MessageEffect.StillLocked), effectsOf(vm))
        // Unlocked for real: the read says nothing.
        core.crypto = null
        vm.unlockBody()
        vm.unlockDone(requireNotNull(vm.unlock.value).seq, ok = true)
        assertEquals(listOf<MessageEffect>(MessageEffect.StillLocked), effectsOf(vm))
    }

    /**
     * #2777 review: the body's Unlock reads the message again with the shown page kept, never the loading state,
     * so a conversation card doesn't shrink to a spinner under the finger (#2007).
     */
    @Test
    fun aBodyUnlockReadsAgainWithThePageKept() =
        runTest {
            val core = FakeMessageCore()
            val vm = messageViewModel(core)
            vm.onShown()
            val before = ready(vm)
            val reads = core.gets.size
            vm.unlockBody()
            val gate = CompletableDeferred<Unit>()
            core.holdGet = gate
            vm.unlockDone(requireNotNull(vm.unlock.value).seq, ok = true)
            assertEquals("kept while it reads", before, vm.state.value)
            gate.complete(Unit)
            assertTrue(vm.state.value is MessageState.Ready)
            assertEquals("read again", reads + 1, core.gets.size)
        }

    @Test
    fun cancellingTheUnlockSaysTheAttachmentNeedsItAndFreesTheNextTap() =
        withCache { cache ->
            val (core, saves) = lockedCore(times = 1)
            val vm = messageViewModel(core = core)
            vm.openAttachment(attachment(partId = "pgp/2"), cache)
            vm.unlockDone(requireNotNull(vm.unlock.value).seq, ok = false)
            assertEquals(1, saves.get())
            assertEquals(listOf<MessageEffect>(MessageEffect.AttachmentNeedsUnlock), effectsOf(vm))
            vm.openAttachment(attachment(partId = "pgp/2"), cache)
            assertEquals(2, saves.get())
        }

    @Test
    fun noScreenLockSaysToSetOneUp() =
        withCache { cache ->
            val (core, _) = lockedCore()
            val vm = messageViewModel(core = core)
            vm.openAttachment(attachment(partId = "pgp/2"), cache)
            vm.unlockUnavailable(requireNotNull(vm.unlock.value).seq)
            assertNull(vm.unlock.value)
            assertEquals(listOf<MessageEffect>(MessageEffect.ScreenLockMissing), effectsOf(vm))
        }

    @Test
    fun anUnlockAfterTheScreenWasLeftRetriesNothing() =
        withCache { cache ->
            val (core, saves) = lockedCore()
            val vm = messageViewModel(core = core)
            vm.openAttachment(attachment(partId = "pgp/2"), cache)
            val request = requireNotNull(vm.unlock.value)
            vm.onHidden(leftForGood = true)
            assertNull(vm.unlock.value)
            vm.unlockDone(request.seq, ok = true)
            assertEquals(1, saves.get())
            assertEquals(emptyList<java.io.File>(), openedFiles(vm))
            // The next visit's own prompt isn't answered by the old one's late result.
            vm.openAttachment(attachment(partId = "pgp/3"), cache)
            val next = requireNotNull(vm.unlock.value)
            assertTrue(next.seq != request.seq)
            vm.unlockDone(request.seq, ok = true)
            assertEquals(next, vm.unlock.value)
        }

    @Test
    fun leavingWhileAShownPromptWaitsDropsItsRequest() =
        withCache { cache ->
            // #2777 review: a prompt shown and then left with no answer to come leaves no request behind.
            val (core, saves) = lockedCore()
            val vm = messageViewModel(core = core)
            vm.openAttachment(attachment(partId = "pgp/2"), cache)
            val request = requireNotNull(vm.unlock.value)
            assertTrue(vm.firstShow(request.seq))
            vm.onHidden(leftForGood = true)
            assertNull(vm.unlock.value)
            vm.unlockDone(request.seq, ok = true)
            assertEquals(1, saves.get())
        }

    @Test
    fun aRotationKeepsThePromptAndItsRetry() =
        withCache { cache ->
            val (core, saves) = lockedCore(times = 1)
            val vm = messageViewModel(core = core)
            vm.openAttachment(attachment(partId = "pgp/2"), cache)
            val request = requireNotNull(vm.unlock.value)
            vm.onHidden(leftForGood = false)
            assertEquals(request, vm.unlock.value)
            vm.unlockDone(request.seq, ok = true)
            assertEquals(2, saves.get())
            assertEquals(1, openedFiles(vm).size)
        }

    /** Save as's picked document (#2764): what was copied into it, and whether it was removed. */
    private class FakeTarget(
        private val copies: Boolean = true,
    ) : SaveTarget {
        val copied = mutableListOf<java.io.File>()
        var removed = false

        override suspend fun copy(file: java.io.File): Boolean {
            copied += file
            return copies && file.exists()
        }

        override suspend fun remove() {
            removed = true
        }

        var promptsClosed = 0

        override fun promptClosed() {
            promptsClosed++
        }
    }

    @Test
    fun aSaveAsThatFinishesAfterTheScreenIsGoneKeepsItsFile() =
        withCache { cache ->
            // #2969 review: the view model is cleared while the copy runs. A copy that then works keeps its file; one
            // that then fails removes the picker's new document.
            for (works in listOf(true, false)) {
                val ended = CompletableDeferred<Boolean>()
                var deleted = false
                val target =
                    DocumentTarget(copier = { ended.await() }, isEmpty = { true }, delete = { deleted = true })
                val vm = messageViewModel(core = FakeMessageCore())
                vm.saveAttachment(attachment(name = "plain.txt", partId = "2"), cache, target)
                vm.viewModelScope.cancel()
                assertFalse("still copying", deleted)
                ended.complete(works)
                assertEquals("works $works", !works, deleted)
            }
        }

    @Test
    fun saveAsNeedingTheScreenLockAsksThenCopiesIt() =
        withCache { cache ->
            val (core, saves) = lockedCore(times = 1)
            val vm = messageViewModel(core = core)
            val target = FakeTarget()
            vm.saveAttachment(attachment(partId = "pgp/2"), cache, target)
            val request = requireNotNull(vm.unlock.value)
            assertTrue(request.purpose is UnlockPurpose.Save)
            assertEquals(emptyList<MessageEffect>(), effectsOf(vm))
            assertFalse("the prompt keeps it", target.removed)
            vm.unlockDone(request.seq, ok = true)
            assertEquals(2, saves.get())
            assertEquals(1, target.copied.size)
            assertFalse(target.removed)
            assertEquals(listOf<MessageEffect>(MessageEffect.AttachmentSaved), effectsOf(vm))
        }

    @Test
    fun saveAsThatCantUnlockRemovesTheEmptyDocument() =
        withCache { cache ->
            val (core, _) = lockedCore()
            val vm = messageViewModel(core = core)
            val cancelled = FakeTarget()
            vm.saveAttachment(attachment(partId = "pgp/2"), cache, cancelled)
            vm.unlockDone(requireNotNull(vm.unlock.value).seq, ok = false)
            val stillLocked = FakeTarget()
            vm.saveAttachment(attachment(partId = "pgp/2"), cache, stillLocked)
            vm.unlockDone(requireNotNull(vm.unlock.value).seq, ok = true)
            val noLock = FakeTarget()
            vm.saveAttachment(attachment(partId = "pgp/2"), cache, noLock)
            vm.unlockUnavailable(requireNotNull(vm.unlock.value).seq)
            assertTrue(cancelled.removed && stillLocked.removed && noLock.removed)
            assertEquals(
                listOf<MessageEffect>(
                    MessageEffect.AttachmentNotSaved(SaveRefusal.NEEDS_UNLOCK),
                    MessageEffect.StillLocked,
                    MessageEffect.AttachmentNotSaved(SaveRefusal.NO_SCREEN_LOCK),
                ),
                effectsOf(vm),
            )
        }

    @Test
    fun leavingDuringSaveAsPromptRemovesTheDocument() =
        withCache { cache ->
            val (core, saves) = lockedCore(times = 1)
            val vm = messageViewModel(core = core)
            val target = FakeTarget()
            vm.saveAttachment(attachment(partId = "pgp/2"), cache, target)
            val request = requireNotNull(vm.unlock.value)
            vm.onHidden(leftForGood = true)
            assertTrue(target.removed)
            vm.unlockDone(request.seq, ok = true)
            assertEquals("a late answer saves nothing", 1, saves.get())
            assertEquals(emptyList<java.io.File>(), target.copied)
        }

    @Test
    fun aPromptClosedWithNoAnswerSaysSoOnceAndFreesTheNextTap() =
        withCache { cache ->
            // #2777 QA: Back on the system PIN screen sent no answer; the screen's stand-in cancel says so instead.
            val (core, saves) = lockedCore(times = 1)
            val vm = messageViewModel(core = core)
            vm.openAttachment(attachment(partId = "pgp/2"), cache)
            val seq = requireNotNull(vm.unlock.value).seq
            assertTrue(vm.unlockClosed(seq))
            assertNull(vm.unlock.value)
            assertFalse("counted once", vm.unlockClosed(seq))
            // The library's own cancel comes after all: nothing more is said.
            vm.unlockDone(seq, ok = false)
            assertEquals(listOf<MessageEffect>(MessageEffect.AttachmentNeedsUnlock), effectsOf(vm))
            vm.openAttachment(attachment(partId = "pgp/2"), cache)
            assertEquals("the tap works again", 2, saves.get())
        }

    @Test
    fun anAnswerBeforeTheStandInCancelCountsAndTheStandInDoesNot() =
        withCache { cache ->
            val (core, saves) = lockedCore(times = 1)
            val vm = messageViewModel(core = core)
            vm.openAttachment(attachment(partId = "pgp/2"), cache)
            val seq = requireNotNull(vm.unlock.value).seq
            vm.unlockDone(seq, ok = true)
            assertFalse(vm.unlockClosed(seq))
            assertEquals(2, saves.get())
            assertEquals(1, openedFiles(vm).size)
            assertFalse(MessageEffect.AttachmentNeedsUnlock in effectsOf(vm))
        }

    @Test
    fun aSuccessAfterTheStandInCancelStillOpensTheAttachmentOnce() =
        withCache { cache ->
            // #2777 review: the user unlocked just as the screen counted the prompt closed.
            val (core, saves) = lockedCore(times = 1)
            val vm = messageViewModel(core = core)
            vm.openAttachment(attachment(partId = "pgp/2"), cache)
            val seq = requireNotNull(vm.unlock.value).seq
            vm.unlockClosed(seq)
            vm.unlockDone(seq, ok = true)
            assertEquals(2, saves.get())
            assertEquals(1, openedFiles(vm).size)
            vm.unlockDone(seq, ok = true)
            assertEquals("one retry", 2, saves.get())
        }

    @Test
    fun saveAsClosedWithNoAnswerKeepsTheDocumentUntilTheRealAnswer() =
        withCache { cache ->
            // #2777 review: a late success copies into it, so it isn't removed on the stand-in cancel.
            val (core, saves) = lockedCore(times = 1)
            val vm = messageViewModel(core = core)
            val late = FakeTarget()
            vm.saveAttachment(attachment(partId = "pgp/2"), cache, late)
            val seq = requireNotNull(vm.unlock.value).seq
            vm.unlockClosed(seq)
            assertEquals("the conversation stops waiting for it (#2958)", 1, late.promptsClosed)
            assertFalse(late.removed)
            vm.unlockDone(seq, ok = true)
            assertEquals(2, saves.get())
            assertEquals(1, late.copied.size)
            assertFalse(late.removed)
            assertEquals(
                listOf<MessageEffect>(
                    MessageEffect.AttachmentNotSaved(SaveRefusal.NEEDS_UNLOCK),
                    MessageEffect.AttachmentSaved,
                ),
                effectsOf(vm),
            )
        }

    @Test
    fun saveAsClosedWithNoAnswerRemovesTheDocumentOnceNoAnswerCanCome() =
        withCache { cache ->
            val (core, saves) = lockedCore()
            val vm = messageViewModel(core = core)
            // The real answer is a cancel.
            val cancelled = FakeTarget()
            vm.saveAttachment(attachment(partId = "pgp/2"), cache, cancelled)
            val first = requireNotNull(vm.unlock.value).seq
            vm.unlockClosed(first)
            vm.unlockDone(first, ok = false)
            assertTrue(cancelled.removed)
            // Another prompt shows: the old one's answer can't come any more, and a late one does nothing.
            val replaced = FakeTarget()
            vm.saveAttachment(attachment(partId = "pgp/2"), cache, replaced)
            val second = requireNotNull(vm.unlock.value).seq
            vm.unlockClosed(second)
            assertFalse(replaced.removed)
            vm.openAttachment(attachment(partId = "pgp/3"), cache)
            assertFalse("not until the new prompt shows (#2777 review)", replaced.removed)
            vm.promptShown(requireNotNull(vm.unlock.value).seq)
            assertTrue(replaced.removed)
            val savesBefore = saves.get()
            vm.unlockDone(second, ok = true)
            assertEquals(savesBefore, saves.get())
            assertEquals(emptyList<java.io.File>(), replaced.copied)
            vm.unlockDone(requireNotNull(vm.unlock.value).seq, ok = false)
            // The screen left for good.
            val left = FakeTarget()
            vm.saveAttachment(attachment(partId = "pgp/2"), cache, left)
            vm.unlockClosed(requireNotNull(vm.unlock.value).seq)
            vm.onHidden(leftForGood = true)
            assertTrue(left.removed)
        }

    @Test
    fun aPromptHoldsTheAppLockOffUntilItsFirstAnswerOnly() =
        withCache { cache ->
            // #2777 review: a late answer after the stand-in cancel must not end the pause a second time.
            val (core, _) = lockedCore(times = 1)
            val vm = messageViewModel(core = core)
            vm.openAttachment(attachment(partId = "pgp/2"), cache)
            val seq = requireNotNull(vm.unlock.value).seq
            assertEquals("not before it shows", 0L, vm.pauseHolder)
            vm.promptShown(seq)
            assertEquals(seq, vm.pauseHolder)
            assertTrue(vm.unlockClosed(seq, seen = true))
            assertEquals("a prompt seen closing ends it", 0L, vm.pauseHolder)
            // The next prompt shows; the old one's late answer leaves its pause alone.
            vm.unlockBody()
            val next = requireNotNull(vm.unlock.value).seq
            vm.promptShown(next)
            vm.unlockDone(seq, ok = false)
            assertEquals(next, vm.pauseHolder)
            vm.unlockDone(next, ok = false)
            assertEquals(0L, vm.pauseHolder)
        }

    @Test
    fun aPromptThatNeverTookTheFocusKeepsTheAppLockOffUntilItsAnswer() =
        withCache { cache ->
            // #2777 review: it may still show late, so the lock must not come down behind it.
            val (core, saves) = lockedCore(times = 1)
            val vm = messageViewModel(core = core)
            vm.openAttachment(attachment(partId = "pgp/2"), cache)
            val seq = requireNotNull(vm.unlock.value).seq
            vm.promptShown(seq)
            assertTrue(vm.unlockClosed(seq, seen = false))
            assertNull("the tap is free again", vm.unlock.value)
            assertEquals(seq, vm.pauseHolder)
            vm.unlockDone(seq, ok = true)
            assertEquals(0L, vm.pauseHolder)
            assertEquals("its success still opens", 2, saves.get())
            // The screen leaving ends a pause still held.
            vm.unlockBody()
            val body = requireNotNull(vm.unlock.value).seq
            vm.promptShown(body)
            vm.unlockClosed(body, seen = false)
            vm.onHidden(leftForGood = true)
            assertEquals(0L, vm.pauseHolder)
        }

    @Test
    fun anUnseenPromptsPauseEndsAfterTheLimit() =
        runTest {
            // #2777 review: one whose answer never comes mustn't keep the app lock off while the reader is open.
            val lock = AppLock(FakeAppSettings())
            val vm = messageViewModel(appLock = lock)
            vm.unlockBody()
            val seq = requireNotNull(vm.unlock.value).seq
            vm.promptShown(seq)
            vm.unlockClosed(seq, seen = false)
            advanceTimeBy(PROMPT_UNSEEN_PAUSE_MS - 1)
            assertEquals(seq, vm.pauseHolder)
            assertEquals(1, lock.pauseOwners)
            advanceTimeBy(2)
            assertEquals(0L, vm.pauseHolder)
            assertEquals(0, lock.pauseOwners)
        }

    @Test
    fun oneCardsAnswerLeavesTheAppLockHeldForAnotherCardsPrompt() {
        // #2777 review: a conversation's cards share the app lock; card B's answer can't end card A's pause.
        val lock = AppLock(FakeAppSettings())
        val a = messageViewModel(appLock = lock)
        val b = messageViewModel(appLock = lock)
        a.unlockBody()
        val seqA = requireNotNull(a.unlock.value).seq
        a.promptShown(seqA)
        a.unlockClosed(seqA, seen = false)
        b.unlockBody()
        val seqB = requireNotNull(b.unlock.value).seq
        b.promptShown(seqB)
        assertEquals(2, lock.pauseOwners)
        b.unlockDone(seqB, ok = false)
        assertEquals("A still holds it", 1, lock.pauseOwners)
        a.unlockDone(seqA, ok = false)
        assertEquals(0, lock.pauseOwners)
        // Another screen's own prompt takes the pause over: a late release leaves it.
        a.unlockBody()
        val again = requireNotNull(a.unlock.value).seq
        a.promptShown(again)
        lock.beginAuthentication()
        a.unlockDone(again, ok = false)
        assertEquals(0, lock.pauseOwners)
    }

    @Test
    fun aRefusedPromptKeepsTheUnansweredSaveAsAndSaysAnotherUnlockIsOpen() =
        withCache { cache ->
            // #2777 review: the older prompt is still up, so the new one isn't shown, and the older one's success
            // must still save into its document.
            val (core, saves) = lockedCore(times = 2)
            val vm = messageViewModel(core = core)
            val waiting = FakeTarget()
            vm.saveAttachment(attachment(partId = "pgp/2"), cache, waiting)
            val first = requireNotNull(vm.unlock.value).seq
            vm.promptShown(first)
            vm.unlockClosed(first, seen = false)
            val refused = FakeTarget()
            vm.saveAttachment(attachment(partId = "pgp/3"), cache, refused)
            vm.unlockRefused(requireNotNull(vm.unlock.value).seq)
            assertNull(vm.unlock.value)
            assertTrue(refused.removed)
            assertFalse(waiting.removed)
            assertEquals(first, vm.pauseHolder)
            vm.unlockDone(first, ok = true)
            assertEquals(1, waiting.copied.size)
            assertEquals(3, saves.get())
            // The body's Unlock refused the same way says so too.
            vm.unlockBody()
            vm.unlockRefused(requireNotNull(vm.unlock.value).seq)
            assertEquals(MessageEffect.UnlockBusy, effectsOf(vm).last())
            assertEquals(2, effectsOf(vm).count { it == MessageEffect.UnlockBusy })
        }

    @Test
    fun saveAsThatFailsOtherwiseKeepsTodaysTextAndRemovesTheDocument() =
        withCache { cache ->
            val (core, _) = lockedCore(failure = { AttachmentFailure.NotFound() })
            val vm = messageViewModel(core = core)
            val target = FakeTarget()
            vm.saveAttachment(attachment(partId = "pgp/2"), cache, target)
            assertNull(vm.unlock.value)
            assertTrue(target.removed)
            assertEquals(
                listOf<MessageEffect>(MessageEffect.AttachmentNotSaved(SaveRefusal.FAILED)),
                effectsOf(vm),
            )
            // A copy that fails removes it too.
            core.duringSave = {}
            val refused = FakeTarget(copies = false)
            vm.saveAttachment(attachment(name = "plain.txt", partId = "2"), cache, refused)
            assertTrue(refused.removed)
        }

    @Test
    fun anEncryptedAttachmentWhoseKeysAreLostSaysSoWithNoPrompt() =
        withCache { cache ->
            // #2777 QA row 9: clearing the screen lock invalidates the key that wrapped the secret keys, for good, and the
            // core says KeysUnavailable. The tap says the keys can't be unlocked here any more, with no prompt; it's not
            // "no app can open it", and not "set up a screen lock", which wouldn't bring them back.
            val (core, _) = lockedCore(failure = { AttachmentFailure.KeysUnavailable() })
            val vm = messageViewModel(core = core)
            vm.openAttachment(attachment(partId = "pgp/2"), cache)
            assertNull(vm.unlock.value)
            assertTrue(openedFiles(vm).isEmpty())
            assertEquals(listOf<MessageEffect>(MessageEffect.AttachmentKeysUnavailable), effectsOf(vm))
            // Save as says the same, and the picked document goes.
            val target = FakeTarget()
            vm.saveAttachment(attachment(partId = "pgp/2"), cache, target)
            assertNull(vm.unlock.value)
            assertTrue(target.removed)
            assertEquals(MessageEffect.AttachmentNotSaved(SaveRefusal.KEYS_UNAVAILABLE), effectsOf(vm).last())
            // Another failure of the same part is an ordinary one.
            val (failing, _) = lockedCore(failure = { AttachmentFailure.Storage() })
            val other = messageViewModel(core = failing)
            other.openAttachment(attachment(partId = "pgp/2"), cache)
            assertEquals(MessageEffect.AttachmentCantOpen, effectsOf(other).last())
            other.saveAttachment(attachment(partId = "pgp/2"), cache, FakeTarget())
            assertEquals(MessageEffect.AttachmentNotSaved(SaveRefusal.FAILED), effectsOf(other).last())
        }

    @Test
    fun theLostKeysNoticeIsTheKeysText() {
        assertEquals(
            R.string.pgp_failure_keys_unavailable,
            attachmentNoticeText(MessageEffect.AttachmentKeysUnavailable),
        )
        assertEquals(
            R.string.pgp_failure_keys_unavailable,
            attachmentNoticeText(MessageEffect.AttachmentNotSaved(SaveRefusal.KEYS_UNAVAILABLE)),
        )
    }

    @Test
    fun unlockingTheBodyReadsTheMessageAgain() {
        val core = FakeMessageCore()
        val vm = messageViewModel(core = core)
        val before = core.gets.size
        vm.unlockBody()
        val request = requireNotNull(vm.unlock.value)
        assertEquals(UnlockPurpose.Body, request.purpose)
        // A second tap while the prompt is up asks nothing more.
        vm.unlockBody()
        assertEquals(request, vm.unlock.value)
        vm.unlockDone(request.seq, ok = false)
        assertEquals("a cancel reads nothing", before, core.gets.size)
        vm.unlockBody()
        vm.unlockDone(requireNotNull(vm.unlock.value).seq, ok = true)
        assertEquals(before + 1, core.gets.size)
    }
}

/** The file [MessageViewModel.attachmentFile] wrote, or null when it wrote none. */
private suspend fun MessageViewModel.fileFor(
    partId: String,
    dir: java.io.File,
): java.io.File? = (attachmentFile(partId, dir) as? AttachmentResult.Written)?.file

/** The screen went behind [print]'s dialog, which had opened, and came back (#1833). */
private fun MessageViewModel.backFromThePrint(print: MessageEffect.Print) {
    printDialogOpened(print)
    backFromTheSheet()
}

/** The screen went behind the share sheet or print dialog it opened, and came back (#1407 QA). */
private fun MessageViewModel.backFromTheSheet() {
    onScreenPaused()
    onScreenResumed()
}
