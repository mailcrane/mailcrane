package app.mailcrane.core

import android.content.Context
import app.mailcrane.contacts.AndroidContactPhotos
import app.mailcrane.contacts.AndroidDeviceContacts
import app.mailcrane.contacts.ContactPhotos
import app.mailcrane.contacts.DeviceContacts
import app.mailcrane.work.OutboxChangeFlow
import app.mailcrane.work.OutboxChanges
import app.mailcrane.work.OutboxSender
import dagger.Module
import dagger.Provides
import dagger.hilt.InstallIn
import dagger.hilt.android.qualifiers.ApplicationContext
import dagger.hilt.components.SingletonComponent
import kotlinx.coroutines.flow.Flow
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

    @Provides
    fun provideMessageCore(core: UniffiMailboxCore): MessageCore = core

    @Provides
    fun provideFolderAdminCore(core: UniffiMailboxCore): FolderAdminCore = core

    @Provides
    fun provideLiveUpdatesEngine(core: UniffiMailboxCore): LiveUpdatesEngine = core

    @Provides
    fun provideJmapPushCore(core: UniffiMailboxCore): JmapPushCore = core

    @Provides
    fun provideNotificationsCore(core: UniffiMailboxCore): NotificationsCore = core

    @Provides
    @Singleton
    fun provideComposeCore(
        @ApplicationContext context: Context,
        outbox: OutboxSender,
    ): ComposeCore = UniffiComposeCore(dbPath = dbPath(context), outbox = outbox)

    /** The accounts whose outbox may have changed (#1358): the open Outbox re-reads on each. */
    @Provides
    @OutboxChangeFlow
    fun provideOutboxChanges(): Flow<Long> = OutboxChanges.flow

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

    private fun dbPath(context: Context): String = databasePath(context)
}

/** The app's database: in app-private storage that is never backed up. */
fun databasePath(context: Context): String = File(context.noBackupFilesDir, "mailcrane.sqlite").path
