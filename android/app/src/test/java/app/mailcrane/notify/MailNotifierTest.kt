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
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowSystemClock
import java.time.Duration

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
        MailNotifier.forgetPostsForTest()
        SnoozeNotifier.forgetPostsForTest()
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
            setOf(
                ShownMail(7, 1, "<7@example.net>"),
                ShownMail(8, 1, "<8@example.net>"),
                ShownMail(9, 2, "<9@example.net>"),
            ),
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
    fun withdrawingAnAccountsLastMessagesThenSweepingTakesItsSummary() {
        notifier.post(listOf(mail(7), mail(8)), hideContent = false)
        notifier.post(listOf(mail(9, account = 2)), hideContent = false)
        assertEquals(5, manager.activeNotifications.size)

        notifier.withdraw(listOf(7L, 8L))
        // Withdrawing never cancels a summary: that would take a child being posted along.
        assertEquals(3, manager.activeNotifications.size)

        notifier.sweepSummaries(keepSummariesOf = emptySet())
        val left = manager.activeNotifications
        assertEquals(listOf(ShownMail(9, 2, "<9@example.net>")), notifier.shownMail())
        assertEquals(2, left.size)
        val summary = left.single { isSummary(it.notification) }
        assertEquals(posted(9).group, summary.notification.group)
    }

    @Test
    fun withdrawingOneOfTwoKeepsTheSummary() {
        notifier.post(listOf(mail(7), mail(8)), hideContent = false)
        notifier.withdraw(listOf(7L))
        notifier.sweepSummaries(keepSummariesOf = emptySet())
        assertEquals(listOf(ShownMail(8, 1, "<8@example.net>")), notifier.shownMail())
        assertEquals(1, manager.activeNotifications.count { isSummary(it.notification) })
    }

    @Test
    fun aNotificationButtonLeavesTheSummaryForTheNextCheck() {
        // What NotificationActionReceiver does on Archive or Mark read, outside the checker's lock:
        // only the child goes (#1454 review). The check the action starts sweeps the summary.
        notifier.post(listOf(mail(1)), hideContent = false)
        notifier.withdraw(listOf(1L))
        assertEquals(emptyList<ShownMail>(), notifier.shownMail())
        assertEquals(1, manager.activeNotifications.count { isSummary(it.notification) })
        notifier.sweepSummaries(keepSummariesOf = emptySet())
        assertEquals(0, manager.activeNotifications.size)
    }

    @Test
    fun aMessageSharingANotificationIdNeverTakesTheOthersAway() {
        // 0x40000001 and 1 map to the same notification id.
        notifier.post(listOf(mail(1)), hideContent = false)
        notifier.withdraw(listOf(0x40000001L))
        assertEquals(listOf(ShownMail(1, 1, "<1@example.net>")), notifier.shownMail())
    }

    @Test
    fun theSummaryOfAnAccountJustPostedToStays() {
        // A summary cancel takes its children along, ones the system doesn't list yet among them.
        notifier.post(listOf(mail(7)), hideContent = false)
        notifier.post(listOf(mail(9, account = 2)), hideContent = false)
        val group = posted(7).group
        notifier.withdraw(listOf(7L, 9L))
        notifier.sweepSummaries(keepSummariesOf = setOf(1L))
        assertEquals(emptyList<ShownMail>(), notifier.shownMail())
        val summary = manager.activeNotifications.single { isSummary(it.notification) }
        assertEquals(group, summary.notification.group)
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
    fun aSummaryLeftAloneIsSweptAndOneWithAnOldBuildsChildStays() {
        // Account 1: its only message swiped away. Account 2: a child posted by an older build,
        // without the message extras, so shownMail() never lists it.
        notifier.post(listOf(mail(7)), hideContent = false)
        manager.cancel(MailNotifier.notificationId(7))
        notifier.post(listOf(mail(9, account = 2)), hideContent = false)
        val group = posted(9).group
        val old =
            NotificationCompat
                .Builder(context, posted(9).channelId)
                .setSmallIcon(R.drawable.ic_mc_mail)
                .setGroup(group)
                .build()
        manager.notify(MailNotifier.notificationId(9), old)
        assertEquals(emptyList<ShownMail>(), notifier.shownMail())

        notifier.sweepSummaries(keepSummariesOf = emptySet())

        val summaries = manager.activeNotifications.filter { isSummary(it.notification) }
        assertEquals(listOf(group), summaries.map { it.notification.group })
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
        notifier.sweepSummaries(keepSummariesOf = emptySet())
        assertEquals(1, manager.activeNotifications.size)
        assertEquals(SnoozeNotifier.TAG, manager.activeNotifications.single().tag)
    }

    /** Each shown notification as "account kind", so the expected sets can be written by hand. */
    private fun shade(): Set<String> =
        manager.activeNotifications
            .map {
                val n = it.notification
                when {
                    it.tag == SnoozeNotifier.TAG -> "notice ${it.id}"
                    isSummary(n) -> "${MailNotifier.accountOfChannel(n.channelId)} summary"
                    else -> "${MailNotifier.accountOfChannel(n.channelId)} message ${it.id}"
                }
            }.toSet()

    @Test
    fun turningHidingOnTakesAwayWhatShowsASenderOrSubject() {
        // #2581: account 1 posted while nothing was hidden, account 2 after; a notice of each kind; and a
        // message notification from an older build, which says nothing of what it shows.
        notifier.post(listOf(mail(7), mail(8)), hideContent = false)
        notifier.post(listOf(mail(9, account = 2)), hideContent = true)
        SnoozeNotifier.notify(context, listOf(WokenMessage(1, null, "Lunch", "Ana", 3)), hideContent = false)
        SnoozeNotifier.notify(context, listOf(WokenMessage(2, null, "Lunch", "Ana", 4)), hideContent = true)
        val old =
            NotificationCompat
                .Builder(context, posted(9).channelId)
                .setSmallIcon(R.drawable.ic_mc_mail)
                .setGroup(posted(9).group)
                .setContentTitle("Carol")
                .build()
        manager.notify(MailNotifier.notificationId(11), old)

        notifier.withdrawShownContent()

        assertEquals(setOf("2 message 9", "2 summary", "notice 4"), shade())
    }

    @Test
    fun aPostTheSystemDoesNotListYetIsStillTakenAway() {
        // #2633 review: the system lists a post a moment later, or never while the user has it snoozed. This
        // process remembers what it posted with content and cancels it by id.
        val seen = mutableListOf<Int>()
        recording(seen).post(listOf(mail(21), mail(22)), hideContent = false)
        val id = MailNotifier.notificationId(21)
        assertEquals(0, manager.activeNotifications.size)
        assertTrue(id in MailNotifier.idsPostedWithContent())

        notifier.withdrawShownContent()

        assertFalse(id in MailNotifier.idsPostedWithContent())
        assertFalse(MailNotifier.notificationId(22) in MailNotifier.idsPostedWithContent())
    }

    @Test
    fun aPostWithContentFromBeforeARestartIsStillTakenAway() {
        // #2635: posted with content, then snoozed by the user in the shade (so not listed), then the process
        // restarted. Its memory of the post is gone; the list kept on disk still names it.
        recording(mutableListOf()).post(listOf(mail(24)), hideContent = false)
        MailNotifier.forgetPostsForTest()
        val id = MailNotifier.notificationId(24)
        assertEquals(setOf(id), ContentPosts.ids(context, ContentPosts.Kind.MAIL))

        notifier.withdrawShownContent()

        assertEquals(emptySet<Int>(), ContentPosts.ids(context, ContentPosts.Kind.MAIL))
    }

    @Test
    fun aPostIsKeptOnDiskBeforeItShows() {
        // #2635 review: the entry is written before the post, so a process killed just after it still has
        // it. A refused post keeps its entry, which is harmless.
        val notifier = recording(mutableListOf(), MailNotifier.notificationId(26))
        notifier.post(listOf(mail(26)), hideContent = false)
        assertEquals(setOf(MailNotifier.notificationId(26)), ContentPosts.ids(context, ContentPosts.Kind.MAIL))
    }

    @Test
    fun aWithdrawnPostLeavesTheListOnDisk() {
        // #2635 review: so the list's places hold only posts that may still be shown.
        notifier.post(listOf(mail(27)), hideContent = false)
        notifier.withdraw(listOf(27L))
        assertEquals(emptySet<Int>(), ContentPosts.ids(context, ContentPosts.Kind.MAIL))
    }

    @Test
    fun anEntryPostedAgainDuringASweepIsKept() {
        // #2635 review: a sweep forgets only what it read; a post meanwhile, with a newer time, stays.
        val id = MailNotifier.notificationId(28)
        // Two adds in one millisecond before the read, one after: the third is still newer than what was read.
        ContentPosts.add(context, ContentPosts.Kind.MAIL, listOf(id), now = 1_000)
        ContentPosts.add(context, ContentPosts.Kind.MAIL, listOf(id), now = 1_000)
        val read = ContentPosts.entries(context, ContentPosts.Kind.MAIL)
        ContentPosts.add(context, ContentPosts.Kind.MAIL, listOf(id), now = 1_000)
        ContentPosts.removeIfUnchanged(context, ContentPosts.Kind.MAIL, read)
        assertEquals(setOf(id), ContentPosts.ids(context, ContentPosts.Kind.MAIL))
        ContentPosts.removeIfUnchanged(
            context,
            ContentPosts.Kind.MAIL,
            ContentPosts.entries(context, ContentPosts.Kind.MAIL),
        )
        assertEquals(emptySet<Int>(), ContentPosts.ids(context, ContentPosts.Kind.MAIL))
    }

    @Test
    fun anEntryFromBeforeARebootIsDropped() {
        // #2635 review: times are since boot, so one later than now was written before a reboot, whose
        // notifications are gone. A clock change never ages an entry.
        ContentPosts.add(context, ContentPosts.Kind.MAIL, listOf(1), now = 1_000_000)
        ContentPosts.add(context, ContentPosts.Kind.MAIL, listOf(2), now = 1_000)
        assertEquals(setOf(2), ContentPosts.ids(context, ContentPosts.Kind.MAIL))
    }

    @Test
    fun aPostHiddenSinceARestartIsNotTakenAway() {
        // #2635: the list is cleared of an id posted hidden again, so that notification stays.
        notifier.post(listOf(mail(25)), hideContent = false)
        MailNotifier.forgetPostsForTest()
        notifier.post(listOf(mail(25)), hideContent = true)
        assertEquals(emptySet<Int>(), ContentPosts.ids(context, ContentPosts.Kind.MAIL))
        notifier.withdrawShownContent()
        assertEquals(setOf("1 message 25", "1 summary"), shade())
    }

    @Test
    fun aHiddenPostSwipedAwayLeavesNoSummaryBehind() {
        // #2633 self-review: a hidden post the user swiped away is no child once the system had time to list it.
        notifier.post(listOf(mail(5)), hideContent = true)
        manager.cancel(MailNotifier.notificationId(5))
        notifier.post(listOf(mail(6)), hideContent = false)
        ShadowSystemClock.advanceBy(Duration.ofSeconds(6))

        notifier.withdrawShownContent()

        assertEquals(emptySet<String>(), shade())
    }

    @Test
    fun aHiddenPostJustMadeKeepsItsSummary() {
        // Posted a moment ago, it may not be listed yet: its summary stays rather than take it away.
        notifier.post(listOf(mail(5)), hideContent = true)
        notifier.post(listOf(mail(6)), hideContent = false)
        notifier.withdrawShownContent()
        assertEquals(setOf("1 message 5", "1 summary"), shade())
    }

    @Test
    fun aPostWithContentHiddenLaterIsNoLongerRemembered() {
        notifier.post(listOf(mail(23)), hideContent = false)
        notifier.post(listOf(mail(23)), hideContent = true)
        assertFalse(MailNotifier.notificationId(23) in MailNotifier.idsPostedWithContent())
        notifier.withdrawShownContent()
        assertEquals(setOf("1 message 23", "1 summary"), shade())
    }

    @Test
    fun withNothingShownWithContentNothingIsTakenAway() {
        notifier.post(listOf(mail(7)), hideContent = true)
        SnoozeNotifier.notify(context, listOf(WokenMessage(1, null, "Lunch", "Ana", 3)), hideContent = true)
        notifier.withdrawShownContent()
        assertEquals(setOf("1 message 7", "1 summary", "notice 3"), shade())
    }

    /**
     * A notifier whose posts go to [seen] (#1472): every id it is asked to post, in order. It
     * refuses the ids in [refused], as a permission revoked mid-post does.
     */
    private fun recording(
        seen: MutableList<Int>,
        vararg refused: Int,
    ) = MailNotifier(context) { id, _ ->
        seen += id
        id !in refused
    }

    private fun summaryOf(account: Long) = MailNotifier.summaryId(account)

    @Test
    fun aStopAfterAPostStillPostsThatAccountsSummary() {
        val seen = mutableListOf<Int>()
        val notifier = recording(seen, MailNotifier.notificationId(2))
        val handled = notifier.post(listOf(mail(1), mail(2)), hideContent = false)
        assertEquals(listOf(mail(1)), handled)
        assertEquals(listOf(MailNotifier.notificationId(1), MailNotifier.notificationId(2), summaryOf(1)), seen)
    }

    @Test
    fun aStopBeforeAnyPostPostsNoSummary() {
        val seen = mutableListOf<Int>()
        val notifier = recording(seen, MailNotifier.notificationId(1))
        val handled = notifier.post(listOf(mail(1), mail(2)), hideContent = true)
        assertEquals(emptyList<NewMailNotification>(), handled)
        assertEquals(listOf(MailNotifier.notificationId(1)), seen)
    }

    @Test
    fun aStopInTheSecondAccountKeepsTheFirstsSummaryAndPostsNothingMore() {
        val seen = mutableListOf<Int>()
        val notifier = recording(seen, MailNotifier.notificationId(3))
        val batch = listOf(mail(1), mail(2), mail(3, account = 2), mail(4, account = 2))
        val handled = notifier.post(batch, hideContent = false)
        assertEquals(listOf(mail(1), mail(2)), handled)
        assertEquals(
            listOf(
                MailNotifier.notificationId(1),
                MailNotifier.notificationId(2),
                summaryOf(1),
                MailNotifier.notificationId(3),
            ),
            seen,
        )
    }

    @Test
    fun withNotificationsNotAllowedNothingIsPostedAndAllIsHandled() {
        shadowOf(context).denyPermissions(Manifest.permission.POST_NOTIFICATIONS)
        val seen = mutableListOf<Int>()
        val batch = listOf(mail(1), mail(2))
        assertEquals(batch, recording(seen).post(batch, hideContent = false))
        assertEquals(emptyList<Int>(), seen)
    }
}
