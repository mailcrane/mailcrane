package app.mailcrane.ui.folders

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import app.mailcrane.StartLog
import app.mailcrane.core.CoreEvent
import app.mailcrane.core.FolderRole
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.MailboxCore
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.core.SyncFailure
import app.mailcrane.core.UNIFIED_FOLDER_ID
import dagger.assisted.Assisted
import dagger.assisted.AssistedFactory
import dagger.assisted.AssistedInject
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.conflate
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.mapNotNull
import kotlinx.coroutines.flow.onStart
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

data class FolderDrawerState(
    /** The account's folders in the order the core sorted them. */
    val folders: List<FolderSummary> = emptyList(),
    /** The folder whose messages are shown. */
    val selectedFolderId: Long? = null,
    /** No folders are stored yet and the first folder refresh is running. */
    val isLoading: Boolean = true,
    /** Refreshing the folders failed and none are stored, so there is nothing to show. */
    val loadError: SyncErrorKind? = null,
    /** Unread messages in every account's inbox, for "All inboxes" (M4-01). */
    val unifiedUnread: Int = 0,
    /** Whether to offer "Manage folders" (M4-22). */
    val canManageFolders: Boolean = false,
) {
    val selected: FolderSummary?
        get() =
            if (selectedFolderId == UNIFIED_FOLDER_ID) {
                // The Unified Inbox isn't a folder; it reads as one in the list header.
                FolderSummary(UNIFIED_FOLDER_ID, "", FolderRole.INBOX, 0u, unifiedUnread.toUInt())
            } else {
                folders.firstOrNull { it.id == selectedFolderId }
            }
}

/**
 * The folders of one account and which one is open. Shows the stored folders at once, refreshes the
 * list from the server, and re-reads it (with its unread counts) whenever the core reports a change.
 */
@HiltViewModel(assistedFactory = FolderDrawerViewModel.Factory::class)
class FolderDrawerViewModel
    @AssistedInject
    constructor(
        private val core: MailboxCore,
        @Assisted private val accountId: Long,
        /**
         * Where the app opens ("Open the app on", #373): [UNIFIED_FOLDER_ID] or a folder of the account, or
         * null for its inbox. Part of the first state, so no frame shows the inbox first.
         */
        @Assisted startFolderId: Long? = null,
    ) : ViewModel() {
        @AssistedFactory
        interface Factory {
            fun create(
                accountId: Long,
                startFolderId: Long? = null,
            ): FolderDrawerViewModel
        }

        private val _state =
            MutableStateFlow(FolderDrawerState(selectedFolderId = startFolderId?.takeIf { it == UNIFIED_FOLDER_ID }))
        val state: StateFlow<FolderDrawerState> = _state.asStateFlow()

        private val reading = Mutex()

        /**
         * The folder to open once the folders are read, from [startIn] or the start folder. Declared
         * before `init`, which reads it.
         */
        private var pendingStart: Long? = startFolderId?.takeIf { it != UNIFIED_FOLDER_ID }

        init {
            StartLog.drawerCreated(startFolderId, _state.value.selectedFolderId)
            viewModelScope.launch {
                // Unread counts follow message and folder changes. A sync sends many events; one
                // re-read after a burst is enough.
                core.events
                    .filter { it !is CoreEvent.SyncError }
                    .conflate()
                    .collect { reload() }
            }
            viewModelScope.launch {
                reload()
                refresh()
            }
        }

        /** Opens folder [folderId], if the account has it. */
        fun select(folderId: Long) {
            if (folderId == UNIFIED_FOLDER_ID || _state.value.folders.any { it.id == folderId }) {
                _state.update { it.copy(selectedFolderId = folderId) }
            }
        }

        /**
         * Opens folder [folderId] at start ("Last used", #373): now if the folders are read, else once they
         * are. If the account no longer has it, the inbox stays open.
         */
        fun startIn(folderId: Long) {
            if (_state.value.folders.isEmpty()) {
                pendingStart = folderId
            } else {
                select(folderId)
            }
        }

        /** Opens the account's inbox (or its first folder), such as when leaving All inboxes. */
        fun openInbox() {
            _state.update { it.copy(selectedFolderId = defaultFolder(it.folders, null) ?: it.selectedFolderId) }
        }

        /**
         * Which of [candidates] (the open message's neighbours) [origin]'s list still holds, read from the store:
         * the conversation's messages, or for a folder or the Unified Inbox, the candidates themselves asked
         * about, however much mail arrived since (#580). For "After deleting or moving": one pane, the list isn't
         * shown while a message is open, so the order it last reported may still hold a message that left
         * meanwhile (#514). Empty when the list can't be read, so the list shows instead (#566 review).
         */
        suspend fun idsNow(
            origin: Origin,
            candidates: List<Long>,
        ): List<Long> =
            try {
                when {
                    // The folder it was opened from: a Trash or Spam conversation reads that folder's (#2150). The
                    // candidates are kept, so an older one just read is still there in a read at the cap (#2905).
                    origin.threadId != null ->
                        core
                            .listThreadMessages(
                                origin.threadId,
                                origin.folderId.takeIf { it != UNIFIED_FOLDER_ID },
                                candidates,
                            ).map { it.id }
                    origin.folderId == UNIFIED_FOLDER_ID -> core.stillListed(null, candidates)
                    else -> core.stillListed(origin.folderId, candidates)
                }
            } catch (e: SyncFailure) {
                emptyList()
            }

        /**
         * Where tapping [messageId] in [from] leads (#1043): compose for a draft (a folder's list, search, a
         * conversation, All inboxes), editing its Drafts copy (#1245 review), else the message screen. The folder
         * shown is read when asked. A lookup that fails, whatever the error, opens it to read, unless it is a row of
         * the Drafts folder's own list: a tap never crashes the app.
         */
        suspend fun opening(
            messageId: Long,
            from: OpenedFrom,
        ): MessageOpening =
            messageOpening(messageId, from, _state.value.selected) { id ->
                try {
                    core.draftToEdit(id)
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    null
                }
            }

        /** Tries again after the folder list couldn't be loaded. */
        fun retry() {
            _state.update { it.copy(isLoading = it.folders.isEmpty(), loadError = null) }
            viewModelScope.launch { refresh() }
        }

        /** Lists the folders on the server, then re-reads them; opens the inbox if nothing is open. */
        private suspend fun refresh() {
            try {
                val inbox = core.refreshFolders(accountId)
                reload(preferred = inbox)
                _state.update { it.copy(isLoading = false) }
            } catch (e: SyncFailure.Failed) {
                // With folders stored, keep showing them; the message list reports sync errors.
                failed(e.kind)
                _state.update { it.copy(isLoading = false) }
            }
        }

        /**
         * Another account's stored folders (#1786, #1856): Move for its message, opened from a search of every account
         * or All inboxes, offers only those. Read once, then again after each burst of core events, as [reload] is, so
         * a folder added meanwhile shows without reopening the message. A read that fails emits nothing and is tried
         * again on the next event: nothing is cached for good, and Move stays hidden rather than offering the wrong
         * account's folders.
         */
        fun foldersFlow(accountId: Long): Flow<List<FolderSummary>> =
            // Subscribed before the first read (review of #2844): an event sent while that read runs is kept, and
            // starts one more read, rather than being lost until the next unrelated event.
            core.events
                .filter { it !is CoreEvent.SyncError }
                .map { }
                .onStart { emit(Unit) }
                .conflate()
                .mapNotNull { readFolders(accountId) }
                .distinctUntilChanged()

        private suspend fun readFolders(accountId: Long): List<FolderSummary>? =
            try {
                core.listFolders(accountId)
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                null
            }

        /** Shows [kind] if there are no folders to show instead. */
        private fun failed(kind: SyncErrorKind) {
            // Another sync was saving at the same time; nothing to show (issue #282).
            if (kind == SyncErrorKind.BUSY) return
            _state.update { if (it.folders.isEmpty()) it.copy(loadError = kind) else it }
        }

        /** Re-reads the stored folders, keeping the open folder if it still exists. */
        private suspend fun reload(preferred: Long? = null) {
            reading.withLock {
                val folders =
                    try {
                        core.listFolders(accountId)
                    } catch (e: SyncFailure.Failed) {
                        failed(e.kind)
                        return
                    }
                val unified = core.unifiedUnreadCount()
                val manage = core.canManageFolders(accountId)
                // The start folder, the first time there are folders to look it up in (#373).
                val start = pendingStart?.takeIf { id -> folders.any { it.id == id } }
                if (folders.isNotEmpty()) pendingStart = null
                _state.update { current ->
                    val open =
                        current.selectedFolderId?.takeIf { id ->
                            id == UNIFIED_FOLDER_ID || folders.any { it.id == id }
                        }
                    current.copy(
                        folders = folders,
                        selectedFolderId = start ?: open ?: defaultFolder(folders, preferred),
                        isLoading = current.isLoading && folders.isEmpty(),
                        loadError = if (folders.isEmpty()) current.loadError else null,
                        unifiedUnread = unified,
                        canManageFolders = manage,
                    )
                }
            }
        }
    }

/** The folder to open when none is: the inbox, else [preferred], else the first one. */
internal fun defaultFolder(
    folders: List<FolderSummary>,
    preferred: Long?,
): Long? =
    folders.firstOrNull { it.role == FolderRole.INBOX }?.id
        ?: preferred?.takeIf { id -> folders.any { it.id == id } }
        ?: folders.firstOrNull()?.id
