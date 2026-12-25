package app.mailcrane.ui.message

import app.mailcrane.ui.components.PendingEvents
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

/**
 * Writes a save-as result in its view model's scope (#1871 review), not the screen's: a recreate while the copy
 * runs neither cancels it nor starts it again, and a second save runs beside the first rather than in its place.
 * Whether each one was written is held in [done] for whichever screen is shown when it ends.
 */
class SaveAsWriter(
    private val scope: CoroutineScope,
) {
    /** One per save that ended: true if the document was written. */
    val done = PendingEvents<Boolean>()

    fun write(save: suspend () -> Boolean) {
        scope.launch { done.post(save()) }
    }
}
