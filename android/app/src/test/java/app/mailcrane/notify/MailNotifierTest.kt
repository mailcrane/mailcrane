package app.mailcrane.notify

import android.Manifest
import android.app.Application
import android.app.Notification
import android.app.NotificationManager
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.core.NewMailNotification
import app.mailcrane.core.WokenMessage
import app.mailcrane.work.SnoozeNotifier
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

private fun mail(
    id: Long,
    account: Long = 1,
) = NewMailNotification(
    messageId = id,
    accountId = account,
    accountEmail = "me$account@example.org",
    sender = "Carol",
    subject = "Lunch?",
    receivedAt = 1_000,
    key = "<$id@example.net>",
)

/** #1467 (lock-screen actions) and #1454 (withdrawing what is no longer new). */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class MailNotifierTest {
    private val context: Application = ApplicationProvider.getApplicationContext()
    private val manager = context.getSystemService(NotificationManager::class.java)
    private val notifier = MailNotifier(context)

    @Before
    fun allowNotifications() {
        shadowOf(context).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
    }

    /** The posted notification of message [id]. */
    private fun posted(id: Long): Notification =
        manager.activeNotifications
            .single {
                it.id == MailNotifier.notificationId(id) && !isSummary(it.notification)
            }.notification

    private fun isSummary(n: Notification) = (n.flags and Notification.FLAG_GROUP_SUMMARY) != 0

    private fun actions(n: Notification) =
        (0 until NotificationCompat.getActionCount(n)).map {
            NotificationCompat.getAction(n, it)
        }

    private fun assertBothActionsAskForTheUnlock(n: Notification) {
        val actions = actions(n)
        assertEquals(2, actions.size)
        assertTrue("every action asks for the unlock", actions.all { it?.isAuthenticationRequired == true })
        assertEquals(
            listOf(
                NotificationCompat.Action.SEMANTIC_ACTION_ARCHIVE,
                NotificationCompat.Action.SEMANTIC_ACTION_MARK_AS_READ,
            ),
            actions.map { it?.semanticAction },
        )
        assertEquals(
            listOf(
                context.getString(R.string.notify_action_archive),
                context.getString(R.string.notify_action_mark_read),
            ),
            actions.map { it?.title?.toString() },
        )
        assertTrue("no action opens the app", actions.none { it?.showsUserInterface == true })
    }

    @Test
    @Config(sdk = [Build.VERSION_CODES.S])
    fun onAndroid12TheActionsAskForTheUnlock() {
        notifier.post(listOf(mail(7)), hideContent = false)
        assertBothActionsAskForTheUnlock(posted(7))
    }

    @Test
    @Config(sdk = [Build.VERSION_CODES.S])
    fun onAndroid12HiddenContentKeepsTheActionsBehindTheUnlock() {
        notifier.post(listOf(mail(7)), hideContent = true)
        assertBothActionsAskForTheUnlock(posted(7))
    }

    @Test
    @Config(sdk = [Build.VERSION_CODES.R])
    fun belowAndroid12HiddenContentHasNoActions() {
        notifier.post(listOf(mail(7)), hideContent = true)
        assertEquals(0, actions(posted(7)).size)
    }

    @Test
    @Config(sdk = [Build.VERSION_CODES.R])
    fun belowAndroid12VisibleContentKeepsBothActions() {
        notifier.post(listOf(mail(7)), hideContent = false)
        assertEquals(2, actions(posted(7)).size)
    }

    @Test
    fun theLockScreenVersionHasNoActionsAndSaysNewMessage() {
        notifier.post(listOf(mail(7)), hideContent = false)
        val public = posted(7).publicVersion
        assertEquals(0, actions(public).size)
        assertEquals(
            context.getString(R.string.notify_new_message),
            public.extras.getCharSequence(NotificationCompat.EXTRA_TITLE)?.toString(),
        )
        assertEquals("me1@example.org", public.extras.getCharSequence(NotificationCompat.EXTRA_TEXT)?.toString())
    }

    @Test
    fun eachNotificationTellsWhichMessageItShows() {
        notifier.post(listOf(mail(7), mail(8), mail(9, account = 2)), hideContent = false)
        assertEquals(
            setOf(ShownMail(7, 1), ShownMail(8, 1), ShownMail(9, 2)),
            notifier.shownMail().toSet(),
        )
    }

    @Test
    fun notificationsWithoutTheExtrasAreNeverListed() {
        // Posted by a build before #1454, on the same channel.
        val channel = MailNotifier.ensureChannel(context, 1, "me1@example.org")
        val old =
            NotificationCompat
                .Builder(context, channel)
                .setSmallIcon(R.drawable.ic_mc_mail)
                .setContentTitle("Carol")
                .build()
        manager.notify(MailNotifier.notificationId(5), old)
        assertEquals(emptyList<ShownMail>(), notifier.shownMail())
    }

    @Test
    fun withdrawingAnAccountsLastMessagesTakesItsSummaryToo() {
        notifier.post(listOf(mail(7), mail(8)), hideContent = false)
        notifier.post(listOf(mail(9, account = 2)), hideContent = false)
        assertEquals(5, manager.activeNotifications.size)

        notifier.withdraw(listOf(7L, 8L))

        val left = manager.activeNotifications
        assertEquals(listOf(ShownMail(9, 2)), notifier.shownMail())
        assertEquals(2, left.size)
        val summary = left.single { isSummary(it.notification) }
        assertEquals(posted(9).group, summary.notification.group)
    }

    @Test
    fun withdrawingOneOfTwoKeepsTheSummary() {
        notifier.post(listOf(mail(7), mail(8)), hideContent = false)
        notifier.withdraw(listOf(7L))
        assertEquals(listOf(ShownMail(8, 1)), notifier.shownMail())
        assertEquals(1, manager.activeNotifications.count { isSummary(it.notification) })
    }

    @Test
    fun aNotificationButtonLeavesNothingBehind() {
        // What NotificationActionReceiver does on Archive or Mark read, before the core call.
        notifier.post(listOf(mail(1)), hideContent = false)
        notifier.withdraw(listOf(1L))
        assertEquals(0, manager.activeNotifications.size)
    }

    @Test
    fun aMessageSharingANotificationIdNeverTakesTheOthersAway() {
        // 0x40000001 and 1 map to the same notification id.
        notifier.post(listOf(mail(1)), hideContent = false)
        notifier.withdraw(listOf(0x40000001L))
        assertEquals(listOf(ShownMail(1, 1)), notifier.shownMail())
    }

    @Test
    fun theSummaryOfAnAccountJustPostedToStays() {
        // A summary cancel takes its children along, ones the system doesn't list yet among them.
        notifier.post(listOf(mail(7)), hideContent = false)
        notifier.withdraw(listOf(7L), keepSummariesOf = setOf(1L))
        assertEquals(emptyList<ShownMail>(), notifier.shownMail())
        assertEquals(1, manager.activeNotifications.count { isSummary(it.notification) })
    }

    @Test
    fun withdrawingNothingLeavesEverySummary() {
        notifier.post(listOf(mail(7)), hideContent = false)
        // Message 7 swiped away; its summary stayed.
        manager.cancel(MailNotifier.notificationId(7))
        notifier.withdraw(emptyList())
        assertEquals(1, manager.activeNotifications.size)
    }

    @Test
    fun snoozeNoticesAreNeverWithdrawn() {
        // A snooze notice is tagged and on its own channel, even with the same id.
        notifier.post(listOf(mail(7)), hideContent = false)
        SnoozeNotifier.notify(
            context,
            listOf(WokenMessage(1, null, "Lunch", "Ana", 7)),
        )
        notifier.withdraw(listOf(7L))
        assertEquals(1, manager.activeNotifications.size)
        assertEquals(SnoozeNotifier.TAG, manager.activeNotifications.single().tag)
    }
}
