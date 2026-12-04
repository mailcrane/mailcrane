package app.mailcrane.work

import android.Manifest
import android.app.Application
import android.app.NotificationChannel
import android.app.NotificationManager
import androidx.core.app.NotificationCompat
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.core.WokenMessage
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/** #1368: each notice under its own tagged id; only what was handled is reported. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class SnoozeNotifierTest {
    private val context: Application = ApplicationProvider.getApplicationContext()
    private val manager = context.getSystemService(NotificationManager::class.java)

    @Before
    fun allowNotifications() {
        shadowOf(context).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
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

    @Test
    fun aLargeNoticeIdIsNeverNegative() {
        assertEquals(0x3fffffff, SnoozeNotifier.notificationId(Long.MAX_VALUE))
        assertEquals(7, SnoozeNotifier.notificationId(7))
        assertEquals(0, SnoozeNotifier.notificationId(0x40000000))
    }
}
