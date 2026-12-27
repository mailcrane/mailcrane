package app.mailcrane.work

import android.Manifest
import android.app.Application
import android.app.NotificationChannel
import android.app.NotificationManager
import androidx.core.app.NotificationCompat
import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.emptyPreferences
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.core.WokenMessage
import app.mailcrane.notify.ContentPosts
import app.mailcrane.settings.AppSettings
import app.mailcrane.settings.DataStoreAppSettings
import app.mailcrane.settings.FakeAppSettings
import app.mailcrane.widget.EXTRA_ACCOUNT_ID
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.emitAll
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.yield
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import java.io.IOException

/** #1368: each notice under its own tagged id; only what was handled is reported. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class SnoozeNotifierTest {
    private val context: Application = ApplicationProvider.getApplicationContext()
    private val manager = context.getSystemService(NotificationManager::class.java)

    @Before
    fun allowNotifications() {
        shadowOf(context).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        SnoozeNotifier.forgetPostsForTest()
    }

    private fun woken(notice: Long) = WokenMessage(1, null, "Lunch", "Ana", notice)

    @Test
    fun twoNoticesWithoutARowAndOneSubjectStayApart() {
        val handled = SnoozeNotifier.notify(context, listOf(woken(1), woken(2)))
        assertEquals(listOf(1L, 2L), handled)
        val active = manager.activeNotifications
        assertEquals(2, active.size)
        assertEquals(setOf(SnoozeNotifier.TAG), active.map { it.tag }.toSet())
    }

    @Test
    fun aNoticeNeverReplacesAMailNotificationWithTheSameId() {
        manager.createNotificationChannel(
            NotificationChannel("mail", "Mail", NotificationManager.IMPORTANCE_DEFAULT),
        )
        val mail =
            NotificationCompat
                .Builder(context, "mail")
                .setSmallIcon(R.drawable.ic_mc_mail)
                .setContentTitle("New message")
                .build()
        manager.notify(7, mail)
        SnoozeNotifier.notify(context, listOf(woken(7)))
        assertEquals(2, manager.activeNotifications.size)
    }

    @Test
    fun withNotificationsBlockedEveryNoticeIsHandledAndNonePosted() {
        shadowOf(manager).setNotificationsEnabled(false)
        assertEquals(listOf(5L, 6L), SnoozeNotifier.notify(context, listOf(woken(5), woken(6))))
        assertEquals(0, manager.activeNotifications.size)
    }

    /** Every text the notice carries, wherever a shade or lock screen could show it. */
    private fun texts(): List<String> =
        manager.activeNotifications.flatMap { sbn ->
            val extras = sbn.notification.extras
            listOf(
                extras.getCharSequence(NotificationCompat.EXTRA_TITLE),
                extras.getCharSequence(NotificationCompat.EXTRA_TEXT),
                extras.getCharSequence(NotificationCompat.EXTRA_BIG_TEXT),
                extras.getCharSequence(NotificationCompat.EXTRA_SUB_TEXT),
                sbn.notification.tickerText,
            ).mapNotNull { it?.toString() }
        }

    @Test
    fun switchOffPostsNothingAndHandlesEveryNotice() {
        // #1421: the app's own switch, with the system allowing notifications.
        assertEquals(listOf(5L, 6L), SnoozeNotifier.notify(context, listOf(woken(5), woken(6)), enabled = false))
        assertEquals(0, manager.activeNotifications.size)
    }

    @Test
    fun hideContentKeepsTheTitleAndDropsSenderAndSubject() {
        assertEquals(listOf(1L), SnoozeNotifier.notify(context, listOf(woken(1)), hideContent = true))
        val shown = texts()
        assertEquals(context.getString(R.string.snooze_woken_title), shown.first())
        assertTrue(context.getString(R.string.notify_new_message) in shown)
        assertFalse(shown.toString(), shown.any { "Ana" in it || "Lunch" in it })
    }

    @Test
    fun hideContentWithBlankSenderStillHidesTheSubject() {
        SnoozeNotifier.notify(context, listOf(WokenMessage(1, null, "Lunch", "", 1)), hideContent = true)
        val shown = texts()
        assertFalse(shown.toString(), shown.any { "Lunch" in it })
        assertTrue(context.getString(R.string.notify_new_message) in shown)
    }

    @Test
    fun defaultsAreUnchanged() {
        SnoozeNotifier.notify(context, listOf(woken(1)))
        val text =
            manager.activeNotifications.single().notification.extras.getCharSequence(
                NotificationCompat.EXTRA_TEXT,
            )
        assertEquals("Ana: Lunch", text?.toString())
    }

    @Test
    fun theSettingsAreReadOnEveryWake() =
        runTest {
            // The function both SnoozeWaker and SnoozeWorker post with (#1421).
            val settings = FakeAppSettings()
            val notify = gatedSnoozeNotices(context, settings)
            assertEquals(listOf(1L), notify(listOf(woken(1))))
            assertTrue(texts().any { "Ana: Lunch" in it })

            manager.cancelAll()
            settings.setAppLockEnabled(true)
            assertEquals(listOf(2L), notify(listOf(woken(2))))
            assertFalse(texts().toString(), texts().any { "Ana" in it || "Lunch" in it })

            manager.cancelAll()
            settings.setNotificationsEnabled(false)
            assertEquals(listOf(3L), notify(listOf(woken(3))))
            assertEquals(0, manager.activeNotifications.size)
        }

    @Test
    fun hidingTurnedOnWhileANoticeIsPostedTakesItAway() =
        runTest {
            // #2581: the gate read before the post says nothing is hidden; the app lock is turned on and the
            // shade swept before the notice is there. The read after the post sees the lock.
            val fake = FakeAppSettings()
            var reads = 0
            val settings =
                object : AppSettings by fake {
                    override val contentHidden: Flow<Boolean> = flow { emit(reads++ > 0) }
                    override val readContentHidden: Flow<Boolean?> = flow { emit(reads++ > 0) }
                }
            val notify = gatedSnoozeNotices(context, settings)
            assertEquals(listOf(1L), notify(listOf(woken(1))))
            assertEquals(2, reads)
            assertEquals(0, manager.activeNotifications.size)
            assertFalse(SnoozeNotifier.notificationId(1) in SnoozeNotifier.idsPostedWithContent())
        }

    @Test
    fun aWorkerStoppedDuringTheReadAfterThePostStillTakesTheNoticeAwayAndReportsItHandled() =
        runTest {
            // #2637: the stop lands while the read after the post is under way. The read and the take-away are not
            // cancellable, so the notice goes and is reported handled: a throw would skip the ack and alert twice.
            val fake = FakeAppSettings()
            var reads = 0
            lateinit var running: Job
            val settings =
                object : AppSettings by fake {
                    override val contentHidden: Flow<Boolean> = flow { emit(false) }
                    override val readContentHidden: Flow<Boolean?> =
                        flow {
                            reads++
                            running.cancel()
                            // The suspension point where the stop is delivered, unless the read is not cancellable.
                            yield()
                            emit(true)
                        }
                }
            val notify = gatedSnoozeNotices(context, settings)
            // The result is kept by the job itself: a cancelled job's own await would throw whatever it returned.
            var result: Result<List<Long>>? = null
            running = launch(start = CoroutineStart.LAZY) { result = runCatching { notify(listOf(woken(1))) } }
            running.join()
            assertEquals(listOf(1L), result?.getOrThrow())
            assertEquals(1, reads)
            assertEquals(0, manager.activeNotifications.size)
            assertFalse(SnoozeNotifier.notificationId(1) in SnoozeNotifier.idsPostedWithContent())
        }

    @Test
    fun aFailedSettingsReadAfterThePostTakesNothingAway() =
        runTest {
            // #2716 review: the gate's two reads work (nothing hidden), the read after the post fails. The
            // notice was shown while the file said nothing is hidden, and it is acked, so it stays.
            val file = FailingFromThirdReadDataStore()
            val notify = gatedSnoozeNotices(context, DataStoreAppSettings(file))
            assertEquals(listOf(1L), notify(listOf(woken(1))))
            assertEquals(1, manager.activeNotifications.size)
            assertTrue(SnoozeNotifier.notificationId(1) in SnoozeNotifier.idsPostedWithContent())
            assertTrue(file.failures > 0)
        }

    @Test
    fun aNoticePostedWithContentIsRememberedUntilTakenAway() {
        // #2633 review: cancelled by id too, for a post not listed yet or snoozed by the user.
        SnoozeNotifier.notify(context, listOf(woken(31)))
        assertTrue(SnoozeNotifier.notificationId(31) in SnoozeNotifier.idsPostedWithContent())
        manager.cancelAll()
        SnoozeNotifier.withdrawShownContent(context)
        assertFalse(SnoozeNotifier.notificationId(31) in SnoozeNotifier.idsPostedWithContent())
    }

    @Test
    fun aNoticePostedWithContentBeforeARestartIsStillTakenAway() {
        // #2635: snoozed by the user in the shade (so not listed) and the process restarted: only the list
        // kept on disk still names it.
        SnoozeNotifier.notify(context, listOf(woken(32)))
        manager.cancelAll()
        SnoozeNotifier.forgetPostsForTest()
        val id = SnoozeNotifier.notificationId(32)
        assertEquals(setOf(id), ContentPosts.ids(context, ContentPosts.Kind.SNOOZE))

        SnoozeNotifier.withdrawShownContent(context)

        assertEquals(emptySet<Int>(), ContentPosts.ids(context, ContentPosts.Kind.SNOOZE))
    }

    @Test
    fun aNoticeShownWithContentWhileNothingIsHiddenStays() =
        runTest {
            val notify = gatedSnoozeNotices(context, FakeAppSettings())
            assertEquals(listOf(1L), notify(listOf(woken(1))))
            assertEquals(1, manager.activeNotifications.size)
        }

    @Test
    fun aLargeNoticeIdIsNeverNegative() {
        assertEquals(0x3fffffff, SnoozeNotifier.notificationId(Long.MAX_VALUE))
        assertEquals(7, SnoozeNotifier.notificationId(7))
        assertEquals(0, SnoozeNotifier.notificationId(0x40000000))
    }

    @Test
    fun aNoticeNamesItsAccountAndOnlyARemovedAccountsGo() {
        // #1324: the account rides on the notice, so a removal can take that account's away and no other.
        val woken = listOf(WokenMessage(4, null, "A", "Ana", 1), WokenMessage(5, null, "B", "Bo", 2))
        SnoozeNotifier.notify(context, woken)
        assertEquals(
            setOf(4L, 5L),
            manager.activeNotifications.map { it.notification.extras.getLong(EXTRA_ACCOUNT_ID) }.toSet(),
        )
        SnoozeNotifier.withdrawAccountsExcept(context, setOf(4L))
        assertEquals(listOf(1), manager.activeNotifications.map { it.id })
    }
}

/** A settings file whose first two reads work and every later one fails, as a disk going bad can make it. */
private class FailingFromThirdReadDataStore : DataStore<Preferences> {
    private val state = MutableStateFlow(emptyPreferences())
    private var reads = 0

    /** How many reads failed. */
    var failures = 0

    override val data: Flow<Preferences> =
        flow {
            if (++reads > 2) {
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
