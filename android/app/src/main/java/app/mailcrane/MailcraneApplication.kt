package app.mailcrane

import android.app.Application
import androidx.lifecycle.ProcessLifecycleOwner
import app.mailcrane.core.CoreLog
import app.mailcrane.core.LiveUpdatesObserver
import app.mailcrane.core.TlsSetup
import app.mailcrane.core.databasePath
import app.mailcrane.core.installKeyWrap
import app.mailcrane.core.installSecretStore
import app.mailcrane.core.installSmimeKeys
import app.mailcrane.core.smimeSweepOrphanKeys
import app.mailcrane.security.AppLock
import app.mailcrane.security.CryptoUi
import app.mailcrane.security.GuardedKeyWrap
import app.mailcrane.security.GuardedSmimeKeys
import app.mailcrane.security.KeystoreSecretStore
import app.mailcrane.security.KeystoreSmimeKeys
import app.mailcrane.security.KeystoreWrapKeys
import app.mailcrane.security.PlatformCertValidator
import app.mailcrane.ui.LazyListSetup
import app.mailcrane.work.OutboxSender
import app.mailcrane.work.SnoozeWaker
import dagger.hilt.android.HiltAndroidApp
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import javax.inject.Inject

@HiltAndroidApp
class MailcraneApplication : Application() {
    @Inject lateinit var liveUpdates: LiveUpdatesObserver

    @Inject lateinit var outbox: OutboxSender

    @Inject lateinit var widgets: app.mailcrane.widget.WidgetUpdater

    @Inject lateinit var appLock: AppLock

    @Inject lateinit var newMail: app.mailcrane.notify.NewMailChecker

    @Inject lateinit var backgroundMail: app.mailcrane.sync.BackgroundMail

    @Inject lateinit var backgroundDownloads: app.mailcrane.sync.BackgroundDownloads

    @Inject lateinit var reusedConnections: app.mailcrane.sync.ReusedConnections

    @Inject lateinit var staleAccounts: app.mailcrane.notify.StaleAccountSweep

    @Inject lateinit var snoozeWaker: SnoozeWaker

    override fun onCreate() {
        super.onCreate()
        // Before anything connects: the core checks certificates through Android's trust store.
        TlsSetup.init(this)
        // The core's warnings (a failed sync and which step failed) go to logcat as "mailcrane".
        CoreLog.install()
        // Before any screen shows: lazy lists prefetch as in Compose 1.12, so long flings can't freeze (#2171).
        LazyListSetup.init()
        // Before any screen shows: with the app lock on, the app starts locked (M5-03).
        appLock.start()
        // The core reads and writes credentials only through this store.
        installSecretStore(KeystoreSecretStore(this))
        // The wrapping keys for secrets at rest (ADR 0010, #675). Installing makes no key: one is made only when
        // a secret is first wrapped, and nothing in the app wraps one yet.
        installKeyWrap(GuardedKeyWrap(KeystoreWrapKeys()))
        // The S/MIME private keys and the PKIX check (ADR 0015, #666). Installing touches no key; nothing calls them
        // while the crypto flag is off.
        installSmimeKeys(GuardedSmimeKeys(KeystoreSmimeKeys(), PlatformCertValidator()))
        // A key left without its certificate (the app stopped between the two writes, a delete that failed) goes;
        // off the main thread, and only with the flag on: with it off, no key is ever imported.
        if (CryptoUi.enabled) {
            CoroutineScope(SupervisorJob() + Dispatchers.IO).launch {
                runCatching { smimeSweepOrphanKeys(databasePath(this@MailcraneApplication)) }
            }
        }
        // New mail arrives within seconds while the app is in the foreground (IMAP IDLE); live
        // updates stop when it goes to the background. Accounts added or removed meanwhile are picked up
        // too (#1422).
        ProcessLifecycleOwner
            .get()
            .lifecycle
            .addObserver(liveUpdates)
        // New mail becomes notifications (M4-05): after live updates, and in the background either
        // every ~15 minutes or always-on, as the settings say.
        newMail.start()
        backgroundMail.start()
        // Recent messages are downloaded after each sync when the network and battery allow (M4-25).
        backgroundDownloads.start()
        // Opening mail reuses one connection per account (#294); it is closed when the network
        // changes or the app has been in the background for a minute.
        reusedConnections.start()
        // Recovers sends interrupted by a stopped app, then sends what's queued.
        outbox.start()
        // The home-screen widget follows mail changes (M4-11).
        widgets.start()
        // Notifications and channels of accounts no longer on this device, a late post after a removal
        // among them, go (#1324, #1439); off the main thread.
        staleAccounts.start()
        // The background snooze wake is set for the next wake time whenever the app starts, even with no screen
        // shown (#1426); off the main thread.
        CoroutineScope(SupervisorJob() + Dispatchers.IO).launch { snoozeWaker.reschedule() }
        // Attachments opened more than a day ago (M2-04), and every decrypted one (#526): a message
        // left open when the app was stopped never deleted its own.
        val startedAt = System.currentTimeMillis()
        Thread {
            app.mailcrane.ui.message
                .clearOldAttachments(this)
            app.mailcrane.ui.message
                .clearProtectedAttachments(
                    app.mailcrane.ui.message
                        .attachmentCacheDir(this),
                    startedAt,
                )
        }.start()
    }
}
