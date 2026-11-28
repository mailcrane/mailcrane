package app.mailcrane.settings

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.emitAll
import kotlinx.coroutines.flow.flow

/**
 * [FakeAppSettings] whose "Open the app on", "Mark as read", "After deleting or moving", swipe, link cleaning
 * and link confirmation settings emit nothing until [open], as DataStore before its first read on a cold start
 * (#581, #654, #696).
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
}
