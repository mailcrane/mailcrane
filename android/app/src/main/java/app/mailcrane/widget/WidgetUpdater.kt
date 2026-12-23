package app.mailcrane.widget

import android.content.Context
import androidx.glance.appwidget.updateAll
import app.mailcrane.core.CoreEvent
import app.mailcrane.core.MailboxCore
import app.mailcrane.settings.AppSettings
import dagger.hilt.android.qualifiers.ApplicationContext
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.FlowPreview
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.debounce
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.withIndex
import kotlinx.coroutines.launch
import javax.inject.Inject
import javax.inject.Singleton

/** Redraws the home-screen widget now. An interface so view models can be tested with a fake (#1324). */
fun interface WidgetRefresh {
    suspend fun refresh()
}

/**
 * The `contentHidden` values that redraw the widget: every change, and a first value that hides content
 * (#2724 review). A first `true` may come from a settings file that can't be read (#2716), which no earlier
 * draw followed: a widget an earlier process drew with senders and subjects is then redrawn without them at
 * once. When hiding is really on, that redraw changes nothing. A first `false` is what the widget was last
 * drawn with, so it redraws nothing.
 */
internal fun contentRedraws(contentHidden: Flow<Boolean>): Flow<Boolean> =
    contentHidden
        .distinctUntilChanged()
        .withIndex()
        .filter { (index, hidden) -> index > 0 || hidden }
        .map { it.value }

/** Refreshes the widget after mail changes (M4-11), at most once every couple of seconds. */
@Singleton
class WidgetUpdater
    @Inject
    constructor(
        @ApplicationContext private val context: Context,
        private val core: MailboxCore,
        private val settings: AppSettings,
    ) : WidgetRefresh {
        private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)

        @OptIn(FlowPreview::class)
        fun start() {
            scope.launch {
                core.events
                    .filter { it is CoreEvent.MessagesChanged || it is CoreEvent.FolderChanged }
                    .debounce(DEBOUNCE_MS)
                    .collect { refresh() }
            }
            // Turning the app lock or "hide content" on or off redraws the widget at once.
            scope.launch { contentRedraws(settings.contentHidden).collect { refresh() } }
        }

        /** Redraws every inbox widget now. */
        override suspend fun refresh() {
            try {
                InboxWidget().updateAll(context)
            } catch (_: IllegalStateException) {
                // No widget placed, or the launcher is not ready: nothing to do.
            }
        }

        private companion object {
            const val DEBOUNCE_MS = 2_000L
        }
    }
