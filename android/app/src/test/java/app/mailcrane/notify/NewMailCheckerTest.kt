package app.mailcrane.notify

import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.emptyPreferences
import app.mailcrane.core.MessageAction
import app.mailcrane.core.NewMailNotification
import app.mailcrane.core.NotificationsCore
import app.mailcrane.core.ShownNotification
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.core.SyncFailure
import app.mailcrane.settings.DataStoreAppSettings
import app.mailcrane.settings.FakeAppSettings
import app.mailcrane.settings.retryDelayMs
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.emitAll
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Test
import java.io.IOException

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

    /**
     * The keys [noLongerNew] finds no longer new; every other key is kept, as the core keeps one it
     * holds no copy of. Null means it fails as a broken database would.
     */
    var goneKeys: Set<String>? = emptySet()
    val noLongerNewCalls = mutableListOf<List<ShownNotification>>()

    override suspend fun takeNewMail(): List<NewMailNotification> {
        gate?.await()
        if (takeFails) throw SyncFailure.Failed(SyncErrorKind.STORAGE)
        return pending
    }

    override suspend fun noLongerNew(shown: List<ShownNotification>): List<ShownNotification> {
        noLongerNewCalls += shown
        val gone = goneKeys ?: throw SyncFailure.Failed(SyncErrorKind.STORAGE)
        return shown.filter { it.key in gone || it in goneNamed }
    }

    /** Notifications [noLongerNew] finds no longer new by account and key, besides [goneKeys]. */
    var goneNamed: Set<ShownNotification> = emptySet()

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

    override fun withdraw(messageIds: Collection<Long>) {
        withdrawn += messageIds.toList()
        shown = shown.filterNot { it.messageId in messageIds }
    }

    override fun sweepSummaries(keepSummariesOf: Set<Long>) {
        keptSummaries += keepSummariesOf
    }

    /** How many times every notification with a sender or Subject was taken away (#2581). */
    var contentWithdrawals = 0

    override fun withdrawShownContent() {
        contentWithdrawals++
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

    private fun key(id: Long) = "<$id@example.net>"

    private fun shown(vararg ids: Long) = ids.map { ShownMail(it, 1, key(it)) }

    private fun gone(vararg ids: Long) = ids.map(::key).toSet()

    @Test
    fun notificationsWhoseMessageIsNoLongerNewAreWithdrawn() =
        runTest {
            core.pending = emptyList()
            shade.shown = shown(7, 8, 9)
            core.goneKeys = gone(7, 9)
            checker.checkStored()
            assertEquals(listOf(shown(7, 8, 9).map { it.named() }), core.noLongerNewCalls)
            assertEquals(listOf(listOf(7L, 9L)), shade.withdrawn)
            assertEquals(shown(8), shade.shown)
        }

    @Test
    fun theCoreIsAskedByAccountAndKeyNotRow() =
        runTest {
            // #1548: a folder downloaded again gives a message another row; its account and key stay.
            // The same message in two accounts is two notifications, judged apart.
            core.pending = emptyList()
            shade.shown = listOf(ShownMail(7, 2, "<a@example.net>"), ShownMail(8, 3, "<a@example.net>"))
            core.goneKeys = emptySet()
            core.goneNamed = setOf(ShownNotification(2, "<a@example.net>"))
            checker.checkStored()
            assertEquals(
                listOf(listOf(ShownNotification(2, "<a@example.net>"), ShownNotification(3, "<a@example.net>"))),
                core.noLongerNewCalls,
            )
            assertEquals(listOf(listOf(7L)), shade.withdrawn)
        }

    @Test
    fun aMessageTheStoreDoesNotHoldKeepsItsNotification() =
        runTest {
            // #1548: while its folder is downloaded again, the core finds no copy and returns nothing.
            core.pending = emptyList()
            shade.shown = shown(7, 8)
            core.goneKeys = emptySet()
            checker.checkStored()
            assertEquals(emptyList<List<Long>>(), shade.withdrawn)
            assertEquals(shown(7, 8), shade.shown)
        }

    @Test
    fun anUnreadableStoreWithdrawsNothing() =
        runTest {
            core.pending = emptyList()
            shade.shown = shown(7, 8)
            core.goneKeys = null
            checker.checkStored()
            assertEquals(emptyList<List<Long>>(), shade.withdrawn)
            assertEquals(shown(7, 8), shade.shown)
        }

    @Test
    fun anEmptyShadeAsksTheCoreNothing() =
        runTest {
            core.pending = emptyList()
            checker.checkStored()
            assertEquals(emptyList<List<ShownNotification>>(), core.noLongerNewCalls)
            assertEquals(emptyList<List<Long>>(), shade.withdrawn)
            // A summary a button or a swipe left behind is still swept (#1454 review).
            assertEquals(listOf(emptySet<Long>()), shade.keptSummaries)
        }

    @Test
    fun mailNotPostedKeepsNoSummary() =
        runTest {
            // #1454 review: with the app on screen, message 7 is taken but not posted while the user
            // reads 5. Keeping account 1's summary would leave it alone in the shade for good.
            foreground = true
            shade.shown = shown(5)
            core.goneKeys = gone(5)
            checker.checkStored()
            assertEquals(emptyList<List<Long>>(), posts)
            assertEquals(listOf(listOf(7L)), core.acks)
            assertEquals(listOf(listOf(5L)), shade.withdrawn)
            assertEquals(listOf(emptySet<Long>()), shade.keptSummaries)
        }

    @Test
    fun mailWithNotificationsOffKeepsNoSummary() =
        runTest {
            settings.setNotificationsEnabled(false)
            checker.checkStored()
            assertEquals(emptyList<List<Long>>(), posts)
            assertEquals(listOf(emptySet<Long>()), shade.keptSummaries)
        }

    @Test
    fun mailAPermissionStoppedKeepsNoSummary() =
        runTest {
            // Nothing could be posted: account 1 gets no new child, so its summary may go.
            postable = emptySet()
            checker.checkStored()
            assertEquals(listOf(emptyList<Long>()), posts)
            assertEquals(listOf(emptySet<Long>()), shade.keptSummaries)
        }

    @Test
    fun anUnreadableStoreStillSweepsSummaries() =
        runTest {
            core.pending = emptyList()
            shade.shown = shown(7)
            core.goneKeys = null
            checker.checkStored()
            assertEquals(emptyList<List<Long>>(), shade.withdrawn)
            assertEquals(listOf(emptySet<Long>()), shade.keptSummaries)
        }

    @Test
    fun theSummaryOfAnAccountJustPostedToStays() =
        runTest {
            // Mail 7 of account 1 is posted in the same check that withdraws account 1's message 5:
            // cancelling the summary then would take 7 with it.
            shade.shown = shown(5)
            core.goneKeys = gone(5)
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
            core.goneKeys = gone(5)
            checker.checkStored()
            assertEquals(listOf(emptySet<Long>()), shade.keptSummaries)
        }

    @Test
    fun aFailedTakeStillReconciles() =
        runTest {
            core.takeFails = true
            shade.shown = shown(7)
            core.goneKeys = gone(7)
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
            core.goneKeys = gone(7)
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

    @Test
    fun turningHidingOnTakesAwayWhatIsShownWithContent() =
        runTest {
            // #2581: off at first, so nothing is taken away; each setting turned on takes it away once.
            backgroundScope.launch { checker.withdrawShownContentWhenHidden() }
            runCurrent()
            assertEquals(0, shade.contentWithdrawals)
            settings.setHideContentOutsideApp(true)
            runCurrent()
            assertEquals(1, shade.contentWithdrawals)
            // The lock turned on too: content was already hidden, so nothing new to take away.
            settings.setAppLockEnabled(true)
            runCurrent()
            assertEquals(1, shade.contentWithdrawals)
            settings.setHideContentOutsideApp(false)
            settings.setAppLockEnabled(false)
            runCurrent()
            assertEquals(1, shade.contentWithdrawals)
            settings.setAppLockEnabled(true)
            runCurrent()
            assertEquals(2, shade.contentWithdrawals)
        }

    @Test
    fun hidingTurnedOnAfterAFailedSettingsReadStillTakesAwayWhatIsShown() =
        runTest {
            // #2634: the first reads of the settings file fail. The reads are tried again, so hiding turned on
            // later in this process still sweeps the shade. #2724 review: what was never read sweeps nothing,
            // as a withdrawn notification is never posted again; only a real read that says "hide" does.
            val file = FailingFirstDataStore()
            val fromFile = DataStoreAppSettings(file)
            val checker =
                NewMailChecker(emptyFlow(), core, fromFile, { mail, _ -> mail }, { false }, shade)
            backgroundScope.launch { checker.withdrawShownContentWhenHidden() }
            runCurrent()
            assertEquals(1, file.failures)
            assertEquals(0, shade.contentWithdrawals)
            // Past both pauses before the read is tried again: the second try fails too, the third reads.
            advanceTimeBy(retryDelayMs(0) + 1)
            runCurrent()
            assertEquals(2, file.failures)
            advanceTimeBy(retryDelayMs(1) + 1)
            runCurrent()
            assertEquals(0, shade.contentWithdrawals)
            fromFile.setHideContentOutsideApp(true)
            runCurrent()
            assertEquals(1, shade.contentWithdrawals)
        }

    @Test
    fun aFailedSettingsReadWithHidingOffKeepsTheShownNotifications() =
        runTest {
            // #2724 review: one failed read at start must not cancel the notifications shown with content:
            // the mail was acked, so nothing would post it again once the retry reads "hiding off".
            val file = FailingFirstDataStore()
            val fromFile = DataStoreAppSettings(file)
            val checker =
                NewMailChecker(emptyFlow(), core, fromFile, { mail, _ -> mail }, { false }, shade)
            backgroundScope.launch { checker.withdrawShownContentWhenHidden() }
            runCurrent()
            advanceTimeBy(retryDelayMs(0) + 1)
            runCurrent()
            advanceTimeBy(retryDelayMs(1) + 1)
            runCurrent()
            assertEquals(2, file.failures)
            assertEquals(0, shade.contentWithdrawals)
        }

    @Test
    fun startingWithContentHiddenTakesAwayWhatAnEarlierRunShowed() =
        runTest {
            settings.setAppLockEnabled(true)
            backgroundScope.launch { checker.withdrawShownContentWhenHidden() }
            runCurrent()
            assertEquals(1, shade.contentWithdrawals)
        }

    @Test
    fun aPostWithContentUnderWayIsTakenAwayOnceItIsDone() =
        runTest {
            // The check read the gate (nothing hidden) and waits on the foreground check, holding the lock.
            foregroundGate = CompletableDeferred()
            backgroundScope.launch { checker.withdrawShownContentWhenHidden() }
            val check = launch { checker.checkStored() }
            runCurrent()
            settings.setHideContentOutsideApp(true)
            runCurrent()
            assertEquals(0, shade.contentWithdrawals)
            foregroundGate!!.complete(Unit)
            check.join()
            runCurrent()
            assertEquals(listOf(listOf(7L)), posts)
            assertEquals(listOf(false), hides)
            assertEquals(1, shade.contentWithdrawals)
        }
}

/**
 * A settings file whose first two reads fail, as an unreadable disk can make them (#2634): one for each
 * setting the shade sweep reads.
 */
private class FailingFirstDataStore : DataStore<Preferences> {
    private val state = MutableStateFlow(emptyPreferences())

    /** How many reads failed. */
    var failures = 0

    override val data: Flow<Preferences> =
        flow {
            if (failures < 2) {
                failures++
                throw IOException("The settings file can't be read")
            }
            emitAll(state)
        }

    override suspend fun updateData(transform: suspend (t: Preferences) -> Preferences): Preferences {
        val next = transform(state.value)
        state.value = next
        return next
    }
}
