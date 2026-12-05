package app.mailcrane.notify

import app.mailcrane.settings.FakeAppSettings
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Test

/** The one place new mail and snooze notices read the settings from (#1421). */
class NotificationGateTest {
    @Test
    fun everyCombinationOfTheThreeSettings() =
        runTest {
            // switch, hide content, app lock -> enabled, hideContent
            val rows =
                listOf(
                    Triple(true, false, false) to NotificationGate(enabled = true, hideContent = false),
                    Triple(true, true, false) to NotificationGate(enabled = true, hideContent = true),
                    Triple(true, false, true) to NotificationGate(enabled = true, hideContent = true),
                    Triple(true, true, true) to NotificationGate(enabled = true, hideContent = true),
                    Triple(false, false, false) to NotificationGate(enabled = false, hideContent = false),
                    Triple(false, true, false) to NotificationGate(enabled = false, hideContent = true),
                    Triple(false, false, true) to NotificationGate(enabled = false, hideContent = true),
                    Triple(false, true, true) to NotificationGate(enabled = false, hideContent = true),
                )
            for ((input, expected) in rows) {
                val (enabled, hide, lock) = input
                val settings = FakeAppSettings()
                settings.setNotificationsEnabled(enabled)
                settings.setHideContentOutsideApp(hide)
                settings.setAppLockEnabled(lock)
                assertEquals("switch=$enabled hide=$hide lock=$lock", expected, settings.notificationGate())
            }
        }

    @Test
    fun theDefaultsShowNotificationsWithTheirContent() =
        runTest {
            assertEquals(NotificationGate(enabled = true, hideContent = false), FakeAppSettings().notificationGate())
        }
}
