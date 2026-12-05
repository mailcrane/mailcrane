package app.mailcrane.notify

import android.Manifest
import android.app.Application
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.service.notification.StatusBarNotification
import androidx.core.app.NotificationCompat
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.core.NewMailNotification
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.core.SyncFailure
import app.mailcrane.core.WokenMessage
import app.mailcrane.widget.EXTRA_MESSAGE_ID
import app.mailcrane.widget.WidgetRefresh
import app.mailcrane.work.SnoozeNotifier
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

private fun mail(
    id: Long,
    account: Long,
) = NewMailNotification(
    messageId = id,
    accountId = account,
    accountEmail = "me$account@example.org",
    sender = "Carol",
    subject = "Lunch?",
    receivedAt = 1_000,
    key = "<$id@example.net>",
)

private fun woken(
    account: Long,
    notice: Long,
) = WokenMessage(account, null, "Lunch", "Ana", notice)

/**
 * #1324 and #1439: a removed account's notifications, snooze notices and channel go; everything else
 * stays. Every check reads the system's view (Robolectric's notification manager), not the notifier's.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class AccountChannelsTest {
    private val context: Application = ApplicationProvider.getApplicationContext()
    private val manager = context.getSystemService(NotificationManager::class.java)
    private val notifier = MailNotifier(context)

    @Before
    fun allowNotifications() {
        shadowOf(context).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
    }

    /** Each shown notification as "channel kind detail", so expected sets can be written by hand. */
    private fun shade(): Set<String> = manager.activeNotifications.map(::describe).toSet()

    private fun describe(sbn: StatusBarNotification): String {
        val n = sbn.notification
        val kind =
            when {
                sbn.tag == SnoozeNotifier.TAG -> "notice ${sbn.id}"
                (n.flags and Notification.FLAG_GROUP_SUMMARY) != 0 -> "summary"
                n.extras.containsKey(EXTRA_MESSAGE_ID) -> "message ${n.extras.getLong(EXTRA_MESSAGE_ID)}"
                else -> "other ${sbn.id}"
            }
        return "${n.channelId} $kind"
    }

    private fun channelIds(): Set<String> = manager.notificationChannels.map { it.id }.toSet()

    /** A notification on [channel] that isn't the app's mail, as another feature would post. */
    private fun postOther(
        channel: String,
        id: Int,
    ) {
        manager.createNotificationChannel(NotificationChannel(channel, channel, NotificationManager.IMPORTANCE_LOW))
        manager.notify(
            id,
            NotificationCompat
                .Builder(context, channel)
                .setSmallIcon(R.drawable.ic_mc_mail)
                .setContentTitle("x")
                .build(),
        )
    }

    @Test
    fun aRemovedAccountsNotificationsAndNoticesGoAndTheRestStay() {
        notifier.post(listOf(mail(11, 1), mail(71, 7), mail(72, 7), mail(91, 9), mail(92, 9)), hideContent = false)
        SnoozeNotifier.notify(context, listOf(woken(7, 501), woken(9, 502)))
        postOther("always-on", 900)
        postOther("mail-check", 901)

        pruneAccounts(context, setOf(1L, 7L))

        assertEquals(
            setOf(
                "mail-1 message 11",
                "mail-1 summary",
                "mail-7 message 71",
                "mail-7 message 72",
                "mail-7 summary",
                "snoozed notice 501",
                "always-on other 900",
                "mail-check other 901",
            ),
            shade(),
        )
    }

    @Test
    fun aSnoozeNoticeFromAnOlderBuildNamesNoAccountAndStays() {
        manager.createNotificationChannel(
            NotificationChannel("snoozed", "Snoozed", NotificationManager.IMPORTANCE_DEFAULT),
        )
        val old =
            NotificationCompat
                .Builder(context, "snoozed")
                .setSmallIcon(R.drawable.ic_mc_snooze)
                .setContentTitle("Back from snooze")
                .build()
        manager.notify(SnoozeNotifier.TAG, 3, old)
        pruneAccounts(context, emptySet())
        assertEquals(setOf("snoozed notice 3"), shade())
    }

    @Test
    fun onlyStaleAccountChannelsAreDeletedAndLiveSettingsSurvive() {
        // QA's device: stale mail-1 and mail-3 under the same address as the live mail-7.
        MailNotifier.ensureChannel(context, 1, "test@example.org")
        MailNotifier.ensureChannel(context, 3, "test@example.org")
        // The live account's channel, which the user turned up. Made that way directly: the app can't raise
        // an existing channel's importance, and recreating it through ensureChannel would lower it again.
        manager.createNotificationChannel(
            NotificationChannel("mail-7", "test@example.org", NotificationManager.IMPORTANCE_HIGH).apply {
                group = "accounts"
            },
        )
        val others =
            listOf(
                "always-on",
                "push-check",
                "snoozed",
                "mail-check",
                "mail-abc",
                "mail-",
                "mail-12x",
                "mail--1",
                "mail-99999999999999999999",
            )
        for (id in others) {
            manager.createNotificationChannel(NotificationChannel(id, id, NotificationManager.IMPORTANCE_LOW))
        }

        MailNotifier.pruneChannels(context, setOf(7L))

        assertEquals(
            setOf(
                "mail-7",
                "always-on",
                "push-check",
                "snoozed",
                "mail-check",
                "mail-abc",
                "mail-",
                "mail-12x",
                "mail--1",
                "mail-99999999999999999999",
            ),
            channelIds(),
        )
        assertEquals(NotificationManager.IMPORTANCE_HIGH, manager.getNotificationChannel("mail-7").importance)
        assertTrue("a live account keeps the group", manager.notificationChannelGroups.any { it.id == "accounts" })

        // A second run finds nothing more to delete.
        MailNotifier.pruneChannels(context, setOf(7L))
        assertEquals(10, channelIds().size)
        assertEquals(NotificationManager.IMPORTANCE_HIGH, manager.getNotificationChannel("mail-7").importance)
    }

    @Test
    fun removingTheLastAccountDeletesTheGroupAndAddingMakesItAgain() {
        notifier.post(listOf(mail(11, 1)), hideContent = false)
        manager.createNotificationChannel(NotificationChannel("always-on", "x", NotificationManager.IMPORTANCE_LOW))

        pruneAccounts(context, emptySet())

        assertEquals(emptySet<String>(), shade())
        assertEquals(setOf("always-on"), channelIds())
        assertFalse(manager.notificationChannelGroups.any { it.id == "accounts" })

        notifier.post(listOf(mail(21, 2)), hideContent = false)
        assertEquals(setOf("always-on", "mail-2"), channelIds())
        assertEquals("accounts", manager.getNotificationChannel("mail-2").group)
        assertTrue(manager.notificationChannelGroups.any { it.id == "accounts" })
    }

    @Test
    fun aLatePostForTheRemovedAccountIsStillTakenAway() {
        notifier.post(listOf(mail(11, 1), mail(91, 9)), hideContent = false)
        // Account 9 is removed; then a new-mail check that took its mail just before posts it, which makes
        // its channel again. The prune against the re-read list (or the next start) runs after that.
        notifier.post(listOf(mail(93, 9)), hideContent = false)

        pruneAccounts(context, setOf(1L))

        assertEquals(setOf("mail-1 message 11", "mail-1 summary"), shade())
        assertEquals(setOf("mail-1"), channelIds())
    }

    @Test
    fun withNothingStaleNothingIsTakenAway() {
        notifier.post(listOf(mail(11, 1), mail(21, 2)), hideContent = false)
        SnoozeNotifier.notify(context, listOf(woken(2, 5)))
        val before = shade()
        val channels = channelIds()
        pruneAccounts(context, setOf(1L, 2L))
        pruneAccounts(context, setOf(1L, 2L))
        assertEquals(before, shade())
        assertEquals(channels, channelIds())
    }

    @Test
    fun onlyExactAccountChannelIdsNameAnAccount() {
        assertEquals(7L, MailNotifier.accountOfChannel("mail-7"))
        assertEquals(0L, MailNotifier.accountOfChannel("mail-0"))
        assertEquals(Long.MAX_VALUE, MailNotifier.accountOfChannel("mail-${Long.MAX_VALUE}"))
        val malformed =
            listOf(
                null,
                "",
                "mail-",
                "mail-abc",
                "mail-12x",
                "mail--1",
                "mail-99999999999999999999",
                "mail-check",
                "always-on",
                "push-check",
                "xmail-7",
            )
        for (id in malformed) {
            assertNull(id, MailNotifier.accountOfChannel(id))
        }
    }

    @Test
    fun aFailedReadAtStartPrunesNothing() =
        runTest {
            val pruned = mutableListOf<Set<Long>>()
            val channels = AccountChannels { pruned += it }
            var redraws = 0
            val widgets = WidgetRefresh { redraws++ }
            val ok = pruneAtStart({ throw SyncFailure.Failed(SyncErrorKind.STORAGE) }, channels, widgets)
            assertFalse(ok)
            assertEquals(emptyList<Set<Long>>(), pruned)
            val other = pruneAtStart({ throw IllegalStateException("no store") }, channels, widgets)
            assertFalse(other)
            assertEquals(emptyList<Set<Long>>(), pruned)
            assertEquals(0, redraws)
        }

    @Test
    fun theStartPruneUsesTheAccountsRead() =
        runTest {
            val pruned = mutableListOf<Set<Long>>()
            var redraws = 0
            assertTrue(pruneAtStart({ setOf(7L) }, AccountChannels { pruned += it }, WidgetRefresh { redraws++ }))
            assertEquals(listOf(setOf(7L)), pruned)
            // The widget redraws too, so a removed account's rows don't outlive a start (#1594 review).
            assertEquals(1, redraws)
        }
}
