package app.mailcrane.notify

import android.content.Context
import android.util.Log
import app.mailcrane.core.CoreLog
import app.mailcrane.core.MailcraneCore
import app.mailcrane.widget.WidgetRefresh
import app.mailcrane.widget.WidgetUpdater
import app.mailcrane.work.SnoozeNotifier
import dagger.Binds
import dagger.Module
import dagger.hilt.InstallIn
import dagger.hilt.android.qualifiers.ApplicationContext
import dagger.hilt.components.SingletonComponent
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import javax.inject.Inject
import javax.inject.Singleton

/**
 * Takes away what Android keeps per account once the account is gone (#1324, #1439): its new-mail
 * notifications and their summary, its "Back from snooze" notices, and its notification channel. An
 * interface so view models can be tested with a fake.
 */
fun interface AccountChannels {
    /** Tears down the Android-side state of every account not in [liveAccountIds]. Never throws. */
    suspend fun prune(liveAccountIds: Set<Long>)
}

/** [AccountChannels] on the system's notification manager, off the main thread. */
@Singleton
class SystemAccountChannels
    @Inject
    constructor(
        @ApplicationContext private val context: Context,
    ) : AccountChannels {
        override suspend fun prune(liveAccountIds: Set<Long>) =
            withContext(Dispatchers.IO) { pruneAccounts(context, liveAccountIds) }
    }

/**
 * Withdraws the notifications first, then deletes the channels: deleting a channel dismisses its
 * notifications on a device, but cancelling them doesn't rely on that.
 */
internal fun pruneAccounts(
    context: Context,
    liveAccountIds: Set<Long>,
) {
    MailNotifier.withdrawAccountsExcept(context, liveAccountIds)
    SnoozeNotifier.withdrawAccountsExcept(context, liveAccountIds)
    MailNotifier.pruneChannels(context, liveAccountIds)
}

/**
 * The start-up prune (#1324, #1439): reads the accounts with [readAccountIds] and prunes against
 * them, which also catches a channel or notification a late new-mail post made after a removal, and
 * redraws the widget, so no removed account's rows outlive a start (#1594 review). A failed read prunes
 * and redraws nothing, and logs only the error's class (AGENTS.md §4.4). Returns whether it pruned.
 */
internal suspend fun pruneAtStart(
    readAccountIds: suspend () -> Set<Long>,
    channels: AccountChannels,
    widgets: WidgetRefresh,
): Boolean {
    val live =
        try {
            readAccountIds()
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            Log.w(CoreLog.TAG, "accounts not read at start, nothing pruned: ${e.javaClass.simpleName}")
            return false
        }
    channels.prune(live)
    widgets.refresh()
    return true
}

/** Runs [pruneAtStart] once, off the main thread, when the app starts. */
@Singleton
class StaleAccountSweep
    @Inject
    constructor(
        private val core: MailcraneCore,
        private val channels: AccountChannels,
        private val widgets: WidgetRefresh,
    ) {
        private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

        fun start() {
            scope.launch { pruneAtStart({ core.listAccounts().map { it.id }.toSet() }, channels, widgets) }
        }
    }

@Module
@InstallIn(SingletonComponent::class)
abstract class AccountChannelsModule {
    @Binds
    abstract fun bindAccountChannels(channels: SystemAccountChannels): AccountChannels

    @Binds
    abstract fun bindWidgetRefresh(widgets: WidgetUpdater): WidgetRefresh
}
