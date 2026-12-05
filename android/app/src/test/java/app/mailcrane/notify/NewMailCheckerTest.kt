package app.mailcrane.notify

import app.mailcrane.core.MessageAction
import app.mailcrane.core.NewMailNotification
import app.mailcrane.core.NotificationsCore
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.core.SyncFailure
import app.mailcrane.settings.FakeAppSettings
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Test

private fun mail(id: Long) =
    NewMailNotification(
        messageId = id,
        accountId = 1,
        accountEmail = "me@example.org",
        sender = "Carol",
        subject = "Lunch?",
        receivedAt = 1_000,
        key = "<$id@example.net>",
    )

/** Like the core (#1350): mail is returned on every take until it is acknowledged. */
private class FakeNotifications : NotificationsCore {
    var pending = listOf(mail(7))
    val acks = mutableListOf<List<Long>>()

    /** When set, [takeNewMail] waits for it, so a test can cancel the caller mid-take. */
    var gate: CompletableDeferred<Unit>? = null

    /** When set, [backgroundSync] waits for it, like a slow network sync. */
    var syncGate: CompletableDeferred<Unit>? = null
    var syncs = 0

    /** When true, [takeNewMail] fails as a broken database would. */
    var takeFails = false

    /** What [stillNew] keeps; null means it fails as a broken database would. */
    var stillNewKeeps: Set<Long>? = emptySet()
    val stillNewCalls = mutableListOf<List<Long>>()

    override suspend fun takeNewMail(): List<NewMailNotification> {
        gate?.await()
        if (takeFails) throw SyncFailure.Failed(SyncErrorKind.STORAGE)
        return pending
    }

    override suspend fun stillNew(messageIds: List<Long>): List<Long> {
        stillNewCalls += messageIds
        val keeps = stillNewKeeps ?: throw SyncFailure.Failed(SyncErrorKind.STORAGE)
        return messageIds.filter { it in keeps }
    }

    override suspend fun backgroundSync(deadlineSeconds: Int) {
        syncGate?.await()
        syncs++
    }

    override suspend fun ackNewMail(mail: List<NewMailNotification>) {
        acks += mail.map { it.messageId }
        val keys = mail.map { it.key }
        pending = pending.filterNot { it.key in keys }
    }

    override suspend fun applyAction(
        messageId: Long,
        action: MessageAction,
    ) = Unit
}

/** The system's shade, in memory: what is shown, and what was withdrawn (#1454). */
private class FakeShade : NotificationShade {
    var shown = listOf<ShownMail>()
    val withdrawn = mutableListOf<List<Long>>()
    val keptSummaries = mutableListOf<Set<Long>>()

    override fun shownMail(): List<ShownMail> = shown

    override fun withdraw(
        messageIds: Collection<Long>,
        keepSummariesOf: Set<Long>,
    ) {
        withdrawn += messageIds.toList()
        keptSummaries += keepSummariesOf
        shown = shown.filterNot { it.messageId in messageIds }
    }
}

@OptIn(ExperimentalCoroutinesApi::class)
class NewMailCheckerTest {
    private val core = FakeNotifications()
    private val settings = FakeAppSettings()
    private val shade = FakeShade()
    private val posts = mutableListOf<List<Long>>()
    private val hides = mutableListOf<Boolean>()
    private var foreground = false

    /** When set, the notifier posts only these message ids, like a permission revoked partway. */
    private var postable: Set<Long>? = null

    /** When set, the foreground check waits for it, as `show`'s main-thread hop can. */
    private var foregroundGate: CompletableDeferred<Unit>? = null

    private val checker =
        NewMailChecker(
            events = emptyFlow(),
            core = core,
            settings = settings,
            post = { mail, hide ->
                val handled = postable?.let { only -> mail.filter { it.messageId in only } } ?: mail
                posts += handled.map { it.messageId }
                hides += hide
                handled
            },
            inForeground = {
                foregroundGate?.await()
                foreground
            },
            shade = shade,
        )

    private fun shown(vararg ids: Long) = ids.map { ShownMail(it, 1) }

    @Test
    fun notificationsWhoseMessageIsNoLongerNewAreWithdrawn() =
        runTest {
            core.pending = emptyList()
            shade.shown = shown(7, 8, 9)
            core.stillNewKeeps = setOf(8L)
            checker.checkStored()
            assertEquals(listOf(listOf(7L, 8L, 9L)), core.stillNewCalls)
            assertEquals(listOf(listOf(7L, 9L)), shade.withdrawn)
            assertEquals(shown(8), shade.shown)
        }

    @Test
    fun anUnreadableStoreWithdrawsNothing() =
        runTest {
            core.pending = emptyList()
            shade.shown = shown(7, 8)
            core.stillNewKeeps = null
            checker.checkStored()
            assertEquals(emptyList<List<Long>>(), shade.withdrawn)
            assertEquals(shown(7, 8), shade.shown)
        }

    @Test
    fun anEmptyShadeAsksTheCoreNothing() =
        runTest {
            core.pending = emptyList()
            checker.checkStored()
            assertEquals(emptyList<List<Long>>(), core.stillNewCalls)
            assertEquals(emptyList<List<Long>>(), shade.withdrawn)
        }

    @Test
    fun theSummaryOfAnAccountJustPostedToStays() =
        runTest {
            // Mail 7 of account 1 is posted in the same check that withdraws account 1's message 5:
            // cancelling the summary then would take 7 with it.
            shade.shown = shown(5)
            core.stillNewKeeps = setOf(7L)
            checker.checkStored()
            assertEquals(listOf(listOf(7L)), posts)
            assertEquals(listOf(listOf(5L)), shade.withdrawn)
            assertEquals(listOf(setOf(1L)), shade.keptSummaries)
        }

    @Test
    fun withNothingPostedNoSummaryIsKept() =
        runTest {
            core.pending = emptyList()
            shade.shown = shown(5)
            checker.checkStored()
            assertEquals(listOf(emptySet<Long>()), shade.keptSummaries)
        }

    @Test
    fun aFailedTakeStillReconciles() =
        runTest {
            core.takeFails = true
            shade.shown = shown(7)
            checker.checkStored()
            assertEquals(listOf(listOf(7L)), shade.withdrawn)
        }

    @Test
    fun theShadeIsReconciledWithTheAppOnScreenToo() =
        runTest {
            // Read in the app: nothing is posted, and the old notification goes.
            foreground = true
            core.pending = emptyList()
            shade.shown = shown(7)
            checker.checkStored()
            assertEquals(listOf(listOf(7L)), shade.withdrawn)
        }

    @Test
    fun theAppLockHidesNewMailContent() =
        runTest {
            settings.setAppLockEnabled(true)
            checker.checkStored()
            assertEquals(listOf(true), hides)
        }

    @Test
    fun byDefaultNewMailShowsItsContent() =
        runTest {
            checker.checkStored()
            assertEquals(listOf(false), hides)
        }

    @Test
    fun aTakeCancelledMidCallIsNotAcknowledgedAndTheNextCheckPostsIt() =
        runTest {
            val gate = CompletableDeferred<Unit>()
            core.gate = gate
            val job = launch { checker.checkStored() }
            runCurrent()
            job.cancel()
            gate.complete(Unit)
            advanceUntilIdle()
            assertEquals(emptyList<List<Long>>(), core.acks)
            assertEquals(emptyList<List<Long>>(), posts)

            core.gate = null
            checker.checkStored()
            assertEquals(listOf(listOf(7L)), posts)
            assertEquals(listOf(listOf(7L)), core.acks)
            // Acknowledged: the next check has nothing.
            checker.checkStored()
            assertEquals(1, posts.size)
        }

    @Test
    fun aShowCancelledBeforePostingIsNotAcknowledgedAndTheNextCheckPostsIt() =
        runTest {
            val gate = CompletableDeferred<Unit>()
            foregroundGate = gate
            val job = launch { checker.checkStored() }
            runCurrent()
            job.cancel()
            gate.complete(Unit)
            advanceUntilIdle()
            assertEquals(emptyList<List<Long>>(), core.acks)
            assertEquals(emptyList<List<Long>>(), posts)

            foregroundGate = null
            checker.checkStored()
            assertEquals(listOf(listOf(7L)), posts)
            assertEquals(listOf(listOf(7L)), core.acks)
        }

    @Test
    fun onlyMailThatWasPostedIsAcknowledged() =
        runTest {
            // #1368's sibling: the permission was revoked after the first post.
            core.pending = listOf(mail(7), mail(8))
            postable = setOf(7L)
            checker.checkStored()
            assertEquals(listOf(listOf(7L)), core.acks)
            // The rest comes back on the next take.
            postable = null
            checker.checkStored()
            assertEquals(listOf(listOf(7L), listOf(8L)), core.acks)
        }

    @Test
    fun nothingPostedMeansNoAck() =
        runTest {
            postable = emptySet()
            checker.checkStored()
            assertEquals(emptyList<List<Long>>(), core.acks)
            assertEquals(listOf(mail(7)), core.takeNewMail())
        }

    @Test
    fun mailSeenInTheAppIsAcknowledgedWithoutPosting() =
        runTest {
            foreground = true
            checker.checkStored()
            assertEquals(emptyList<List<Long>>(), posts)
            assertEquals(listOf(listOf(7L)), core.acks)
            // Never notified later, once the app is in the background.
            foreground = false
            checker.checkStored()
            assertEquals(emptyList<List<Long>>(), posts)
        }

    @Test
    fun withNotificationsOffMailIsAcknowledgedWithoutPosting() =
        runTest {
            settings.setNotificationsEnabled(false)
            checker.checkStored()
            assertEquals(emptyList<List<Long>>(), posts)
            assertEquals(listOf(listOf(7L)), core.acks)
        }

    @Test
    fun aWorkersSyncIsFollowedByATakeThatIsPostedAndAcknowledged() =
        runTest {
            checker.syncAndCheck(60)
            assertEquals(1, core.syncs)
            assertEquals(listOf(listOf(7L)), posts)
            assertEquals(listOf(listOf(7L)), core.acks)
        }

    @Test
    fun aSlowSyncDoesNotHoldUpAStoredCheck() =
        runTest {
            // The worker's sync takes minutes; a stored check meanwhile goes ahead at once.
            val sync = CompletableDeferred<Unit>()
            core.syncGate = sync
            val worker = launch { checker.syncAndCheck(480) }
            runCurrent()
            checker.checkStored()
            assertEquals(listOf(listOf(7L)), posts)
            assertEquals(listOf(listOf(7L)), core.acks)
            // The worker's own take, once its sync ends, finds the mail acknowledged.
            sync.complete(Unit)
            advanceUntilIdle()
            worker.join()
            assertEquals(1, posts.size)
        }

    @Test
    fun aWorkersTakeAndAStoredCheckAtOnceDoNotPostTheSameMailTwice() =
        runTest {
            // The worker's take waits mid-call; a stored check starts meanwhile.
            val gate = CompletableDeferred<Unit>()
            core.gate = gate
            val worker = launch { checker.syncAndCheck(60) }
            runCurrent()
            core.gate = null
            val stored = launch { checker.checkStored() }
            runCurrent()
            gate.complete(Unit)
            advanceUntilIdle()
            worker.join()
            stored.join()
            assertEquals(listOf(listOf(7L)), posts)
            assertEquals(listOf(listOf(7L)), core.acks)
        }

    @Test
    fun nothingNewIsNeitherPostedNorAcknowledged() =
        runTest {
            core.pending = emptyList()
            checker.checkStored()
            assertEquals(emptyList<List<Long>>(), posts)
            assertEquals(emptyList<List<Long>>(), core.acks)
        }
}
