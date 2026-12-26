package app.mailcrane.settings

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.emitAll
import kotlinx.coroutines.flow.flow

/**
 * [FakeAppSettings] whose settings-screen values ("Open the app on", "Mark as read", "After deleting or moving", the
 * swipes, the links, appearance, undo send, privacy, app lock, notifications and downloads) emit nothing until [open],
 * as DataStore before its first read on a cold start (#581, #654, #696, #921).
 */
class GatedAppSettings(
    val stored: FakeAppSettings = FakeAppSettings(),
) : AppSettings by stored {
    private val gate = CompletableDeferred<Unit>()

    /** The settings file has been read. */
    fun open() {
        gate.complete(Unit)
    }

    private fun <T> gated(values: Flow<T>): Flow<T> =
        flow {
            gate.await()
            emitAll(values)
        }

    override val startView: Flow<StartView> = gated(stored.startView)
    override val markReadMode: Flow<MarkReadMode> = gated(stored.markReadMode)
    override val afterMoveAction: Flow<AfterMoveAction> = gated(stored.afterMoveAction)
    override val swipeRight: Flow<SwipeAction> = gated(stored.swipeRight)
    override val swipeLeft: Flow<SwipeAction> = gated(stored.swipeLeft)
    override val cleanLinks: Flow<Boolean> = gated(stored.cleanLinks)
    override val confirmLinks: Flow<Boolean> = gated(stored.confirmLinks)
    override val undoSendSeconds: Flow<Int> = gated(stored.undoSendSeconds)
    override val attachmentReminder: Flow<Boolean> = gated(stored.attachmentReminder)
    override val themeMode: Flow<ThemeMode> = gated(stored.themeMode)
    override val dynamicColor: Flow<Boolean> = gated(stored.dynamicColor)
    override val darkMessageBodies: Flow<Boolean> = gated(stored.darkMessageBodies)
    override val groupByConversation: Flow<Boolean> = gated(stored.groupByConversation)
    override val mailboxDensity: Flow<MailboxDensity> = gated(stored.mailboxDensity)
    override val contactPhotos: Flow<Boolean> = gated(stored.contactPhotos)
    override val hideContentOutsideApp: Flow<Boolean> = gated(stored.hideContentOutsideApp)
    override val appLockEnabled: Flow<Boolean> = gated(stored.appLockEnabled)
    override val appLockTimeoutSeconds: Flow<Int> = gated(stored.appLockTimeoutSeconds)
    override val appLockAllowScreenshots: Flow<Boolean> = gated(stored.appLockAllowScreenshots)
    override val contentHidden: Flow<Boolean> = gated(stored.contentHidden)
    override val readContentHidden: Flow<Boolean?> = gated(stored.readContentHidden)
    override val appLockSettings: Flow<AppLockSettings> = gated(stored.appLockSettings)
    override val notificationsEnabled: Flow<Boolean> = gated(stored.notificationsEnabled)
    override val alwaysOnSync: Flow<Boolean> = gated(stored.alwaysOnSync)
    override val backgroundDownload: Flow<BackgroundDownloadSetting> = gated(stored.backgroundDownload)
}
