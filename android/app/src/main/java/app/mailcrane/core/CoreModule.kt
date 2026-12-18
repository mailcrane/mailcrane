package app.mailcrane.core

import android.content.Context
import app.mailcrane.contacts.AndroidContactPhotos
import app.mailcrane.contacts.AndroidDeviceContacts
import app.mailcrane.contacts.ContactPhotos
import app.mailcrane.contacts.DeviceContacts
import app.mailcrane.work.OutboxChangeFlow
import app.mailcrane.work.OutboxChanges
import app.mailcrane.work.OutboxSender
import app.mailcrane.work.SendingAccounts
import app.mailcrane.work.SnoozeWakeSchedule
import app.mailcrane.work.SnoozeWaker
import dagger.Module
import dagger.Provides
import dagger.hilt.InstallIn
import dagger.hilt.android.qualifiers.ApplicationContext
import dagger.hilt.components.SingletonComponent
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.StateFlow
import java.io.File
import javax.inject.Singleton

@Module
@InstallIn(SingletonComponent::class)
object CoreModule {
    @Provides
    @Singleton
    fun provideMailcraneCore(
        @ApplicationContext context: Context,
    ): MailcraneCore = UniffiMailcraneCore(dbPath = dbPath(context))

    // One instance serves every interface: the message screen's changes (mark as read) and live
    // updates reach the message list through the same event listener.
    @Provides
    @Singleton
    fun provideUniffiMailboxCore(
        @ApplicationContext context: Context,
    ): UniffiMailboxCore = UniffiMailboxCore(dbPath = dbPath(context))

    @Provides
    fun provideMailboxCore(core: UniffiMailboxCore): MailboxCore = core

    // The message screen reschedules the background snooze wake after a snooze or unsnooze (#1426).
    @Provides
    fun provideSnoozeWakeSchedule(waker: SnoozeWaker): SnoozeWakeSchedule = waker

    @Provides
    fun provideMessageCore(core: UniffiMailboxCore): MessageCore = core

    @Provides
    fun provideFolderAdminCore(core: UniffiMailboxCore): FolderAdminCore = core

    @Provides
    fun provideLiveUpdatesEngine(core: UniffiMailboxCore): LiveUpdatesEngine = core

    // The same engine as live updates (#1452): removing an account stops its live updates and closes its
    // connections. The other cores' engines hold no live updates.
    @Provides
    fun provideAccountRemoval(core: UniffiMailboxCore): AccountRemoval = core

    // The same engine as syncs and live updates, so the save waits for them and their connections move (#1460).
    @Provides
    fun provideAccountServers(core: UniffiMailboxCore): AccountServers = core

    // One for the process: the app registers it with the lifecycle, and the accounts screen tells it when
    // an account is added or removed (#1422).
    @Provides
    @Singleton
    fun provideLiveUpdatesObserver(engine: LiveUpdatesEngine): LiveUpdatesObserver =
        LiveUpdatesObserver(engine, CoroutineScope(SupervisorJob()), Dispatchers.IO) {
            app.mailcrane.sync.AlwaysOnSyncService.running
        }

    @Provides
    fun provideAccountsChanged(observer: LiveUpdatesObserver): AccountsChanged = observer

    @Provides
    fun provideJmapPushCore(core: UniffiMailboxCore): JmapPushCore = core

    @Provides
    fun provideNotificationsCore(core: UniffiMailboxCore): NotificationsCore = core

    @Provides
    @Singleton
    fun provideComposeCore(
        @ApplicationContext context: Context,
        outbox: OutboxSender,
        mailbox: dagger.Lazy<MailboxCore>,
    ): ComposeCore =
        UniffiComposeCore(
            dbPath = dbPath(context),
            outbox = outbox,
            pushLocalChanges = { mailbox.get().pushLocalChangesSoon(it) },
        )

    /** Answers to calendar invites (#263), queued through the outbox like any send. */
    @Provides
    fun provideInviteCore(
        @ApplicationContext context: Context,
        outbox: OutboxSender,
    ): InviteCore = UniffiInviteCore(dbPath = dbPath(context), outbox = outbox)

    /** Read receipts (#264): Send queues one through the outbox, as an invite's answer; Don't send pushes its flag. */
    @Provides
    fun provideReceiptCore(
        @ApplicationContext context: Context,
        outbox: OutboxSender,
        mailbox: dagger.Lazy<MailboxCore>,
    ): ReceiptCore =
        UniffiReceiptCore(
            dbPath = dbPath(context),
            outbox = outbox,
            pushLocalChanges = { mailbox.get().pushLocalChangesSoon(it) },
        )

    /** The accounts whose outbox may have changed (#1358): the open Outbox re-reads on each. */
    @Provides
    @OutboxChangeFlow
    fun provideOutboxChanges(): Flow<Long> = OutboxChanges.flow

    /** The accounts with a send running now (#1314): the mailbox's "Sending" strip and the Outbox's bars. */
    @Provides
    @SendingAccounts
    fun provideSendingAccounts(): StateFlow<Set<Long>> = OutboxSender.sends.active

    @Provides
    fun provideLinkCleaner(): LinkCleaner = CoreLinkCleaner

    @Provides
    fun provideLinkChecker(): LinkChecker = CoreLinkChecker

    @Provides
    fun provideDeviceContacts(contacts: AndroidDeviceContacts): DeviceContacts = contacts

    @Provides
    fun provideContactPhotos(photos: AndroidContactPhotos): ContactPhotos = photos

    @Provides
    @Singleton
    fun provideAccountSettingsCore(
        @ApplicationContext context: Context,
    ): AccountSettingsCore = UniffiAccountSettingsCore(dbPath = dbPath(context))

    @Provides
    @Singleton
    fun provideAccountDetailsCore(
        @ApplicationContext context: Context,
    ): AccountDetailsCore = UniffiAccountDetailsCore(dbPath = dbPath(context))

    @Provides
    @Singleton
    fun provideStoreCheckCore(
        @ApplicationContext context: Context,
    ): StoreCheckCore = UniffiStoreCheckCore(dbPath = dbPath(context))

    @Provides
    @Singleton
    fun provideRulesCore(
        @ApplicationContext context: Context,
    ): RulesCore = UniffiRulesCore(dbPath = dbPath(context))

    // S/MIME certificates (#669): reached only from the screen behind the crypto flag.
    @Provides
    @Singleton
    fun provideSmimeCertificatesCore(
        @ApplicationContext context: Context,
    ): SmimeCertificatesCore = UniffiSmimeCertificatesCore(dbPath = dbPath(context))

    // OpenPGP keys (#529 part a): reached only from the screens behind the crypto flag.
    @Provides
    @Singleton
    fun providePgpKeysCore(
        @ApplicationContext context: Context,
    ): PgpKeysCore = UniffiPgpKeysCore(dbPath = dbPath(context))

    private fun dbPath(context: Context): String = databasePath(context)
}

/** The app's database: in app-private storage that is never backed up. */
fun databasePath(context: Context): String = File(context.noBackupFilesDir, "mailcrane.sqlite").path
