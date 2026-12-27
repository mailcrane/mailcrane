package app.mailcrane

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.util.Log
import android.widget.Toast
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.viewModels
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.toArgb
import androidx.core.content.ContextCompat
import androidx.fragment.app.FragmentActivity
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import app.mailcrane.contacts.LocalContactPhotos
import app.mailcrane.contacts.NoContactPhotos
import app.mailcrane.core.CoreLog
import app.mailcrane.security.AppLock
import app.mailcrane.security.LockScreen
import app.mailcrane.security.LockUi
import app.mailcrane.security.keepWindowSecure
import app.mailcrane.settings.MailboxDensity
import app.mailcrane.settings.ThemeMode
import app.mailcrane.settings.WelcomeTestMailButton
import app.mailcrane.ui.AccountHome
import app.mailcrane.ui.MailHome
import app.mailcrane.ui.StoreGate
import app.mailcrane.ui.account.AccountsViewModel
import app.mailcrane.ui.account.DebugAccountWarning
import app.mailcrane.ui.account.ManualSetupScreen
import app.mailcrane.ui.components.StartReadFailedState
import app.mailcrane.ui.components.WelcomeState
import app.mailcrane.ui.compose.ComposePrefill
import app.mailcrane.ui.compose.ShareRequest
import app.mailcrane.ui.compose.logLine
import app.mailcrane.ui.compose.replaceWaiting
import app.mailcrane.ui.compose.saveShare
import app.mailcrane.ui.compose.shareOnCreate
import app.mailcrane.ui.compose.shareRequestOf
import app.mailcrane.ui.rememberAccountHomeStates
import app.mailcrane.ui.theme.Appearance
import app.mailcrane.ui.theme.FollowSystemBars
import app.mailcrane.ui.theme.LaunchThemeMirror
import app.mailcrane.ui.theme.LocalDarkMessageBodies
import app.mailcrane.ui.theme.LocalDarkTheme
import app.mailcrane.ui.theme.LocalMailboxDensity
import app.mailcrane.ui.theme.MailcraneDarkColors
import app.mailcrane.ui.theme.MailcraneLightColors
import app.mailcrane.ui.theme.MailcraneTheme
import app.mailcrane.ui.theme.ThemeViewModel
import app.mailcrane.ui.theme.applySystemBarStyle
import app.mailcrane.ui.theme.holdFirstFrameUntil
import app.mailcrane.widget.EXTRA_ACCOUNT_ID
import app.mailcrane.widget.EXTRA_MESSAGE_ID
import app.mailcrane.widget.EXTRA_OPEN_INBOX
import app.mailcrane.work.SnoozeWaker
import dagger.hilt.android.AndroidEntryPoint
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import javax.inject.Inject

// A FragmentActivity because the system unlock prompt (androidx.biometric) needs one.
@AndroidEntryPoint
class MainActivity : FragmentActivity() {
    @Inject lateinit var snoozeWaker: SnoozeWaker

    @Inject lateinit var appLock: AppLock

    @Inject lateinit var settings: app.mailcrane.settings.AppSettings

    /** The stored appearance, density and contact photos; the first frame waits for them (#1142). */
    private val themeModel: ThemeViewModel by viewModels()

    /** A message to open, from a widget tap (M4-11): (account, message). */
    private var openRequest by mutableStateOf<Pair<Long, Long>?>(null)

    /** A share or mail link from another app (#1341), not shown yet: Compose opens with it after the lock. */
    private var shareRequest by mutableStateOf<ComposePrefill?>(null)

    /**
     * Takes [request], a share read from an intent or the saved state (#1341). A refused mail link opens nothing and
     * says so.
     */
    private fun takeShare(request: ShareRequest) {
        NavLog.event(request.logLine())
        when (request) {
            // One still waiting is replaced, and the user told (#1957): never silently.
            is ShareRequest.Open -> shareRequest = replaceWaiting(shareRequest, request.prefill)
            ShareRequest.Refused -> Toast.makeText(this, R.string.share_link_refused, Toast.LENGTH_LONG).show()
        }
    }

    private fun readOpenRequest(intent: Intent?) {
        val message = intent?.getLongExtra(EXTRA_MESSAGE_ID, 0L) ?: 0L
        val account = intent?.getLongExtra(EXTRA_ACCOUNT_ID, 0L) ?: 0L
        val inbox = intent?.getBooleanExtra(EXTRA_OPEN_INBOX, false) == true
        // A message, or (message 0) the account's inbox from a notification group's summary (#926).
        if (account > 0 && (message > 0 || inbox)) openRequest = account to message.coerceAtLeast(0L)
        // Debug builds: where an open request goes (#926), ids only.
        if (message > 0 || inbox) NavLog.event("open request read: account $account message $message inbox $inbox")
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        // The intent the Activity holds is this one now (#926). One without a request ends an older one still
        // waiting (#934 review), so it can't fire later by itself.
        setIntent(intent)
        val before = openRequest
        // A share wins over an open request in the same intent (#1341): its extras aren't read as one.
        val share = shareRequestOf(intent)
        if (share != null) takeShare(share) else readOpenRequest(intent)
        if (openRequest === before) openRequest = null
    }

    /**
     * The in-app appearance choice goes to the system, so the next cold start's launch window and splash follow
     * it (#1178). Done here, in the background, because the call changes the app's configuration and would
     * recreate a visible activity, cutting off the theme fade (#412). A setting changed and then a process death
     * before the next [onStop] is mirrored at the following one, so the launch window lags by one start at worst.
     * The configuration change recreates this stopped activity on the first return after a change, like a rotation
     * does, so state kept only in `remember` (the J/K order) is lost once.
     */
    override fun onStop() {
        super.onStop()
        themeModel.appearance.value?.let { launchThemeMirror.mirror(it.mode) }
    }

    private val launchThemeMirror by lazy { LaunchThemeMirror.forContext(this) }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        // A share not shown yet survives too (#1341).
        saveShare(shareRequest, outState)
        // A request not shown yet survives the Activity being recreated (#926).
        val request = openRequest ?: return
        outState.putLongArray(STATE_OPEN_REQUEST, longArrayOf(request.first, request.second))
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        // Edge to edge from the first frame, with the system's night mode as the best guess until the app's
        // own theme (which may differ) is known below (#412).
        val systemDark =
            resources.configuration.uiMode and android.content.res.Configuration.UI_MODE_NIGHT_MASK ==
                android.content.res.Configuration.UI_MODE_NIGHT_YES
        applySystemBarStyle(systemDark)
        super.onCreate(savedInstanceState)
        StartLog.activityRecreated = savedInstanceState != null
        // A share or mail link (#1341), new or kept across a recreation, never one reopened from Recents.
        val share = shareOnCreate(intent, savedInstanceState)
        share?.let(::takeShare)
        if (savedInstanceState == null) {
            // Reopened from Recents, the task's first intent comes back, extras and all: not a new request
            // (#934 review). A share wins over an open request in the same intent (#1341).
            if (share == null && intent?.flags?.and(Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) == 0) {
                readOpenRequest(intent)
            }
        } else {
            // Checked as a new one is; and not brought back when reopened from Recents (#934 review).
            val fromHistory = intent?.flags?.and(Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) != 0
            savedInstanceState
                .getLongArray(STATE_OPEN_REQUEST)
                ?.takeIf { !fromHistory && it.size == 2 && it[0] > 0 && it[1] >= 0 }
                ?.let {
                    openRequest = it[0] to it[1]
                    NavLog.event("open request restored after recreation: message ${it[1]}")
                }
        }
        // With the app lock on, no screenshots and a blank app-switcher preview (M5-03), unless the
        // user allowed screenshots; and the same, whatever the lock says, while a password field is shown (#2316).
        keepWindowSecure(appLock.window.map { it.secure })
        // Snoozed messages come back when the app opens and on the minute while it's shown (M4-06).
        lifecycleScope.launch {
            repeatOnLifecycle(Lifecycle.State.RESUMED) {
                try {
                    while (true) {
                        snoozeWaker.wake()
                        delay(SNOOZE_CHECK_MS)
                    }
                } finally {
                    // Leaving the screen: the background wake is set for the next wake time (#1426).
                    withContext(NonCancellable) { snoozeWaker.reschedule() }
                }
            }
        }
        // The launch window stays up until the app has composed with the stored appearance, so a cold start
        // never draws a frame in the system theme or dynamic colour before the user's own (#1142). The draw is
        // released from the composition, not from the view model: a flow that has its value isn't yet a tree
        // that has composed with it. At most a second: then the defaults compose, and the draw waits for them too,
        // so a timeout never shows a blank frame (#1142 review); the reason goes to the log.
        // The view model is read here so its stored values start loading now.
        val theme = themeModel
        val gaveUp = mutableStateOf(false)
        var composed = false
        findViewById<android.view.View>(android.R.id.content).holdFirstFrameUntil(
            ready = { composed },
            onTimeout = {
                gaveUp.value = true
                Log.w(CoreLog.TAG, "appearance not read within 1 s; first frame drawn with defaults")
            },
        )
        setContent {
            val stored = theme.appearance.collectAsStateWithLifecycle().value
            val storedDensity = theme.mailboxDensity.collectAsStateWithLifecycle().value
            val storedPhotos = theme.contactPhotos.collectAsStateWithLifecycle().value
            if ((stored == null || storedDensity == null || storedPhotos == null) && !gaveUp.value) {
                // Nothing composed in defaults, so nothing fades from them to the stored theme; and while the
                // draw waits, each held frame only lays out an empty view (#1142 review).
                return@setContent
            }
            // The stored values, or the defaults after the timeout: either way a whole tree, so the draw can go.
            SideEffect { composed = true }
            val appearance = stored ?: Appearance()
            // Picking System lifts an earlier Light or Dark override at once, so System follows the device and
            // not the old choice (#1178); the recreate it causes happens as the theme changes anyway.
            LaunchedEffect(appearance.mode) { launchThemeMirror.mirrorSystemChoiceNow(appearance.mode) }
            val density = storedDensity ?: MailboxDensity.COMFORTABLE
            val contactPhotos = storedPhotos ?: NoContactPhotos
            val dark =
                when (appearance.mode) {
                    ThemeMode.SYSTEM -> isSystemInDarkTheme()
                    ThemeMode.LIGHT -> false
                    ThemeMode.DARK -> true
                }
            // The window behind the UI follows the shown theme, not the launch theme's system-driven colour: below
            // API 31 an in-app Dark on a light phone would otherwise show white in keyboard animations (#1178).
            SideEffect {
                val background = if (dark) MailcraneDarkColors.background else MailcraneLightColors.background
                window.setBackgroundDrawable(android.graphics.drawable.ColorDrawable(background.toArgb()))
            }
            // Status and navigation bar icons readable on the theme actually shown, including the in-app
            // Light/Dark choice (#412).
            FollowSystemBars(dark)
            MailcraneTheme(darkTheme = dark, dynamicColor = appearance.dynamicColor) {
                CompositionLocalProvider(
                    LocalDarkTheme provides dark,
                    LocalDarkMessageBodies provides appearance.darkMessageBodies,
                    LocalMailboxDensity provides density,
                    LocalContactPhotos provides contactPhotos,
                ) {
                    // Nothing from the mailbox is composed until the lock allows it, whatever opened
                    // the app (launcher, widget tap): a widget's message opens after unlocking.
                    val lock by appLock.ui.collectAsStateWithLifecycle()
                    when (lock) {
                        LockUi.LOADING -> Surface(color = MaterialTheme.colorScheme.surface) {}
                        LockUi.LOCKED -> LockScreen(appLock)
                        // The store opens first, so a failed upgrade is said, not shown as no mail (#682).
                        LockUi.UNLOCKED -> StoreGate { AppContent() }
                    }
                }
            }
        }
    }

    @Composable
    private fun AppContent() {
        // The saved accounts, and the one shown, survive restarts (M4-01).
        val accountsModel: AccountsViewModel = hiltViewModel()
        val accounts by accountsModel.state.collectAsStateWithLifecycle()
        var addingAccount by rememberSaveable { mutableStateOf(false) }
        // A widget or notification tap opens that message's account first. One for a removed account opens
        // nothing and says so, once (#1324); one that comes while the accounts are being read waits for them.
        LaunchedEffect(openRequest, accounts.accounts, accounts.loadFailed) {
            val (account, _) = openRequest ?: return@LaunchedEffect
            when (openRequestFor(account, accounts)) {
                OpenRequestAction.Wait -> Unit
                OpenRequestAction.Open -> if (accounts.currentId != account) accountsModel.select(account)
                OpenRequestAction.AccountGone -> {
                    openRequest = null
                    NavLog.event("open request dropped: account $account is gone")
                    Toast.makeText(this@MainActivity, R.string.open_request_account_removed, Toast.LENGTH_LONG).show()
                }
            }
        }
        // A share with no account to send from opens nothing past the Welcome screen and says so, once (#1341); one
        // that comes while the accounts are being read waits for them.
        LaunchedEffect(shareRequest, accounts.accounts, accounts.currentId) {
            if (shareRequest == null || accounts.accounts == null || accounts.currentId != null) return@LaunchedEffect
            shareRequest = null
            NavLog.event("share dropped: no account")
            Toast.makeText(this@MainActivity, R.string.share_needs_account, Toast.LENGTH_LONG).show()
        }
        val id = accounts.currentId
        // Kept while Add account replaces the home, so Back lands on the Settings page it was opened from (#1878).
        val homeStates = rememberAccountHomeStates(id, known = accounts.accounts != null)
        NotificationPermissionPrompt(hasAccount = id != null)
        when {
            addingAccount -> {
                BackHandler { addingAccount = false }
                // Debug builds only: never a real account (#559).
                DebugAccountWarning()
                ManualSetupScreen(onAccountAdded = {
                    // The new account opens once it's read: until then, the mailbox, not the page Add was opened from.
                    homeStates.forgetKept()
                    addingAccount = false
                    accountsModel.added(it)
                })
            }
            // A failed read is said, never shown as "no accounts" (the first-run screen, #792).
            accounts.loadFailed && accounts.accounts == null ->
                Surface(color = MaterialTheme.colorScheme.surface) {
                    StartReadFailedState(onRetry = accountsModel::retryStart)
                }
            accounts.accounts == null -> Surface(color = MaterialTheme.colorScheme.surface) {}
            id != null ->
                // A new key per account, so its screens start fresh.
                AccountHome(homeStates, id) {
                    MailHome(
                        accountId = id,
                        accounts = accounts.accounts.orEmpty(),
                        onSwitchAccount = accountsModel::select,
                        onOpenAccountFolder = accountsModel::openFolder,
                        onAddAccount = { addingAccount = true },
                        onRemoveAccount = accountsModel::remove,
                        onAccountsChanged = accountsModel::refresh,
                        openMessageId = openRequest?.takeIf { it.first == id }?.second,
                        onMessageOpened = { openRequest = null },
                        startInUnified = accounts.startInUnified,
                        startFolderId = accounts.startFolderId,
                        onStartShown = accountsModel::startShown,
                        onFolderShown = accountsModel::folderShown,
                        shareRequest = shareRequest,
                        onShareOpened = { shareRequest = null },
                    )
                }
            else ->
                Surface(color = MaterialTheme.colorScheme.surface) {
                    WelcomeState(
                        onAddAccount = { addingAccount = true },
                        // Debug builds only (#607): the test fixtures without adding an account first.
                        extra = { WelcomeTestMailButton(onAccountsChanged = accountsModel::refresh) },
                    )
                }
        }
    }

    /**
     * Asks once for the notification permission (Android 13+) once there is an account, so new mail
     * can be notified (M4-05). A refusal is remembered; Settings can ask again.
     */
    @Composable
    private fun NotificationPermissionPrompt(hasAccount: Boolean) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        val launcher =
            rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) {
                lifecycleScope.launch { settings.setNotificationPromptAnswered() }
            }
        LaunchedEffect(hasAccount) {
            if (!hasAccount) return@LaunchedEffect
            val granted =
                ContextCompat.checkSelfPermission(this@MainActivity, Manifest.permission.POST_NOTIFICATIONS) ==
                    PackageManager.PERMISSION_GRANTED
            if (!granted && !settings.notificationPromptAnswered.first() && settings.notificationsEnabled.first()) {
                launcher.launch(Manifest.permission.POST_NOTIFICATIONS)
            }
        }
    }
}

private const val SNOOZE_CHECK_MS = 60_000L

/** The saved-state key of an open request not shown yet (#926). */
private const val STATE_OPEN_REQUEST = "app.mailcrane.state.OPEN_REQUEST"
