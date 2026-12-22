package app.mailcrane.notify

import app.mailcrane.settings.AppSettings
import app.mailcrane.settings.contentHidden
import kotlinx.coroutines.flow.first

/**
 * What the user's settings allow a notification about a message to show (#1421): whether to post one
 * at all ([enabled], the in-app notifications switch), and whether to leave out the sender and subject
 * ([hideContent], "Hide message content outside the app" or the app lock, or settings not read: #2716).
 */
data class NotificationGate(
    val enabled: Boolean,
    val hideContent: Boolean,
)

/**
 * Reads the [NotificationGate] now. The one place that combines these settings for notifications:
 * new mail and "Back from snooze" notices both go through it, read just before posting.
 */
suspend fun AppSettings.notificationGate(): NotificationGate =
    NotificationGate(
        enabled = notificationsEnabled.first(),
        hideContent = contentHidden.first(),
    )
