package app.mailcrane.work

import android.content.Context
import android.os.SystemClock
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.Data
import androidx.work.ExistingWorkPolicy
import androidx.work.ListenableWorker
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import app.mailcrane.core.MailboxCore
import app.mailcrane.core.SyncFailure
import dagger.Binds
import dagger.Module
import dagger.hilt.EntryPoint
import dagger.hilt.InstallIn
import dagger.hilt.android.EntryPointAccessors
import dagger.hilt.android.qualifiers.ApplicationContext
import dagger.hilt.components.SingletonComponent
import java.util.concurrent.ConcurrentHashMap
import javax.inject.Inject
import javax.inject.Singleton

/**
 * Asks for a folder to be synced soon, in the background (#1026): when opening a message finds it gone from the
 * server, the folder's normal sync confirms that (IMAP's expunge and VANISHED reports, JMAP's Email/changes) and
 * removes the stale row, so it leaves the list and search results. Opening itself never writes or syncs (#294,
 * #472), and one missing fetch isn't proof enough to delete a row (#986 self-review).
 */
fun interface FolderRefresher {
    fun refreshSoon(folderId: Long)
}

/**
 * [FolderRefresher] through WorkManager: one unique job per folder (`refresh-folder-<id>`, kept if already
 * queued), run when there's a network, so it survives the screen closing and the process dying. A folder asked
 * for again within 30 seconds isn't queued again, so tapping a stale search hit five times starts one sync.
 */
@Singleton
class WorkManagerFolderRefresher
    @Inject
    constructor(
        @ApplicationContext private val context: Context,
    ) : FolderRefresher {
        private val lastAsked = ConcurrentHashMap<Long, Long>()

        override fun refreshSoon(folderId: Long) {
            if (!due(lastAsked, folderId, SystemClock.elapsedRealtime())) return
            FolderRefreshWorker.enqueue(context, folderId)
        }
    }

/** How long a folder asked for stays debounced. */
internal const val FOLDER_REFRESH_DEBOUNCE_MS = 30_000L

/**
 * Whether [folderId] may be queued at [now] (ms since boot), recording it if so: not when it was asked for less
 * than [FOLDER_REFRESH_DEBOUNCE_MS] ago.
 */
internal fun due(
    lastAsked: MutableMap<Long, Long>,
    folderId: Long,
    now: Long,
): Boolean {
    val last = lastAsked[folderId]
    if (last != null && now - last < FOLDER_REFRESH_DEBOUNCE_MS) return false
    lastAsked[folderId] = now
    return true
}

@Module
@InstallIn(SingletonComponent::class)
abstract class FolderRefreshModule {
    @Binds
    abstract fun bindFolderRefresher(impl: WorkManagerFolderRefresher): FolderRefresher
}

/**
 * Syncs [folderId] through [sync], and succeeds whatever it reports: nothing is lost, as the folder's next sync
 * removes a stale row anyway. A job still queued for a folder of a removed account finds no folder (the core's
 * `NotFound`) and ends there, without a retry or a crash (#1439).
 */
internal suspend fun refreshFolder(
    folderId: Long,
    sync: suspend (Long) -> Unit,
): ListenableWorker.Result {
    try {
        sync(folderId)
    } catch (_: SyncFailure) {
        // Nothing to do: see above.
    }
    return ListenableWorker.Result.success()
}

/** Syncs one folder (#1026); see [FolderRefresher]. */
class FolderRefreshWorker(
    context: Context,
    params: WorkerParameters,
) : CoroutineWorker(context, params) {
    @EntryPoint
    @InstallIn(SingletonComponent::class)
    interface Deps {
        fun mailbox(): MailboxCore
    }

    override suspend fun doWork(): Result {
        val folderId = inputData.getLong(KEY_FOLDER, -1L)
        if (folderId < 0) return Result.success()
        val deps = EntryPointAccessors.fromApplication(applicationContext, Deps::class.java)
        return refreshFolder(folderId) { deps.mailbox().syncFolderInBackground(it) }
    }

    companion object {
        private const val KEY_FOLDER = "folder"

        /** The unique work name for [folderId]'s refresh. */
        fun workName(folderId: Long) = "refresh-folder-$folderId"

        fun enqueue(
            context: Context,
            folderId: Long,
        ) {
            val request =
                OneTimeWorkRequestBuilder<FolderRefreshWorker>()
                    .setInputData(Data.Builder().putLong(KEY_FOLDER, folderId).build())
                    .setConstraints(Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build())
                    .build()
            WorkManager.getInstance(context).enqueueUniqueWork(workName(folderId), ExistingWorkPolicy.KEEP, request)
        }
    }
}
