package app.mailcrane.notify

import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationChannelGroup
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.service.notification.StatusBarNotification
import androidx.annotation.VisibleForTesting
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import app.mailcrane.MainActivity
import app.mailcrane.R
import app.mailcrane.core.NewMailNotification
import app.mailcrane.widget.EXTRA_ACCOUNT_ID
import app.mailcrane.widget.EXTRA_MESSAGE_ID
import app.mailcrane.widget.EXTRA_OPEN_INBOX
import app.mailcrane.work.SnoozeNotifier
import dagger.hilt.android.qualifiers.ApplicationContext
import javax.inject.Inject
import javax.inject.Singleton

/**
 * Shows new-mail notifications (M4-05): one channel per account, grouped per account, with Archive
 * and Mark read. With hideContent (the app lock or "Hide message content outside the app" is on)
 * they say "New message" only; on a locked screen they always do.
 *
 * Archive and Mark read change the mailbox, so on Android 12 and up they ask for the device unlock
 * first when tapped on a locked screen (#1467). Below Android 12 the system can't ask, so a
 * notification posted with hideContent carries no actions at all: it shows "New message" only, and
 * the buttons would act on mail nobody saw. A notification posted before the app lock or hiding was
 * turned on is withdrawn then, by [withdrawShownContent] (#2581): it showed the sender and Subject, and
 * its actions.
 *
 * Tapping one opens the message through [MainActivity], so the app lock still applies. Each one
 * carries its message, account and the message's key in its extras, so [shownMail] can tell which
 * message it shows and [withdraw] can take it away once the message is no longer new (#1454). The
 * key, not the row, is what the core checks, as a folder downloaded again gives every row a new id
 * (#1548).
 */
@Singleton
class MailNotifier
    @VisibleForTesting
    internal constructor(
        private val context: Context,
        /** Posts a notification in place of the system, for tests (#1472); null posts for real. */
        private val notifyHook: ((Int, android.app.Notification) -> Boolean)?,
    ) : NotificationShade {
        @Inject
        constructor(
            @ApplicationContext context: Context,
        ) : this(context, null)

        private val manager = NotificationManagerCompat.from(context)

        /** Whether notifications can be shown at all (the permission on Android 13+, and not blocked). */
        fun allowed(): Boolean {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
                ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) !=
                PackageManager.PERMISSION_GRANTED
            ) {
                return false
            }
            return manager.areNotificationsEnabled()
        }

        /**
         * Posts [mail] and returns what it handled, to acknowledge: all of it when notifications aren't
         * allowed (deliberately skipped), else what was posted before a revoked permission stopped it.
         */
        fun post(
            mail: List<NewMailNotification>,
            hideContent: Boolean,
        ): List<NewMailNotification> {
            if (mail.isEmpty() || !allowed()) return mail
            val posted = mutableListOf<NewMailNotification>()
            // Kept across a restart (#2635): what this process remembers dies with it. Written before the
            // posts, so none shows content unlisted (#2635 review); an entry for a post hidden is dropped after.
            if (!hideContent) {
                ContentPosts.add(
                    context,
                    ContentPosts.Kind.MAIL,
                    mail.map { notificationId(it.messageId) },
                )
            }
            try {
                postGroups(mail, hideContent, posted)
            } finally {
                if (hideContent) {
                    ContentPosts.remove(
                        context,
                        ContentPosts.Kind.MAIL,
                        posted.map { notificationId(it.messageId) },
                        durable = true,
                    )
                }
            }
            return posted
        }

        /** [post]'s work: posts [mail] by account into [posted], stopping at the first refused post. */
        private fun postGroups(
            mail: List<NewMailNotification>,
            hideContent: Boolean,
            posted: MutableList<NewMailNotification>,
        ) {
            for ((account, messages) in mail.groupBy { it.accountId }) {
                val email = messages.first().accountEmail
                val channel = ensureChannel(account, email)
                val group = groupKey(account)
                var postedCount = 0
                var stopped = false
                for (m in messages) {
                    val id = notificationId(m.messageId)
                    if (!notify(id, build(m, channel, group, hideContent))) {
                        stopped = true
                        break
                    }
                    val here = PostedHere(account, hideContent, SystemClock.elapsedRealtime())
                    synchronized(postedHere) { postedHere[id] = here }
                    posted += m
                    postedCount++
                }
                // What was posted before a stop still gets its group's summary (#1417 review).
                if (postedCount > 0) {
                    notify(summaryId(account), summary(account, email, channel, group, hideContent))
                }
                if (stopped) return
            }
        }

        /**
         * The new-mail notifications shown now, read back from the system (#1454). Summaries, other
         * channels' notifications and ones without all three extras (posted by an older build) are
         * left out, so nothing ever withdraws them by mistake.
         */
        override fun shownMail(): List<ShownMail> =
            activeMail().filterNot(::isSummary).mapNotNull { sbn ->
                val extras = sbn.notification.extras ?: return@mapNotNull null
                val key = extras.getString(EXTRA_NOTIFY_KEY)
                if (key == null || !extras.containsKey(EXTRA_MESSAGE_ID) || !extras.containsKey(EXTRA_ACCOUNT_ID)) {
                    return@mapNotNull null
                }
                ShownMail(extras.getLong(EXTRA_MESSAGE_ID), extras.getLong(EXTRA_ACCOUNT_ID), key)
            }

        /**
         * Removes the notifications of [messageIds] (#1454), never a summary: cancelling one takes its
         * children with it, a child being posted meanwhile among them, so summaries go only through
         * [sweepSummaries]. A notification id that another message's notification now shows, posted
         * with the message extras, is left alone; one posted by an older build without them is not
         * told apart. Needs no permission and never throws.
         */
        override fun withdraw(messageIds: Collection<Long>) {
            if (messageIds.isEmpty()) return
            val withdrawn = mutableListOf<Int>()
            try {
                val before = activeMail()
                for (messageId in messageIds.toSet()) {
                    val id = notificationId(messageId)
                    val shown = before.firstOrNull { !isSummary(it) && it.id == id }?.notification
                    // Two message ids can share a notification id: never take away another message's.
                    val other = shown?.extras?.takeIf { it.containsKey(EXTRA_MESSAGE_ID) }?.getLong(EXTRA_MESSAGE_ID)
                    if (other != null && other != messageId) continue
                    manager.cancel(id)
                    synchronized(postedHere) { postedHere.remove(id) }
                    withdrawn += id
                }
            } catch (_: RuntimeException) {
                // The system refused (a SecurityException among them): nothing to undo, and nothing to log.
            }
            // Gone, so its entry no longer takes one of the list's places (#2635 review).
            ContentPosts.remove(context, ContentPosts.Kind.MAIL, withdrawn)
        }

        /**
         * Removes each account's summary with no notification left in its group, except those of
         * [keepSummariesOf] (#1454): withdrawn children, a notification button's and the user's swipes
         * all leave one behind. A group with any child left, one from an older build too, keeps its
         * summary. Called under [NewMailChecker]'s lock, where nothing posts meanwhile. Never throws.
         */
        override fun sweepSummaries(keepSummariesOf: Set<Long>) {
            try {
                val active = activeMail()
                val withChildren = active.filterNot(::isSummary).mapNotNull { it.notification.group }.toSet()
                val kept = keepSummariesOf.map(::groupKey).toSet()
                for (summary in active.filter(::isSummary)) {
                    val group = summary.notification.group ?: continue
                    if (group !in withChildren && group !in kept) manager.cancel(summary.tag, summary.id)
                }
            } catch (_: RuntimeException) {
                // The system refused: the summary stays until the next check, and nothing to log.
            }
        }

        /**
         * Cancels each new-mail notification not posted with hideContent (#2581): one posted without it, or by a
         * build before this one, may show a sender and Subject. Those the system lists, and those this process
         * posted with content, by id (#2633 review): a post the system has not listed yet, or one the user
         * snoozed in the shade, is not listed, and a cancel after a notify applies in order. Those a process
         * before this one posted with content too, from [ContentPosts] (#2635). Then the snooze
         * notices likewise ([SnoozeNotifier.withdrawShownContent]) and each account's summary with no child
         * left, counting the ones just cancelled as gone though still listed. Never throws.
         */
        override fun withdrawShownContent() {
            val listed = activeMail()
            val children = listed.filterNot(::isSummary)
            val cancelled = mutableSetOf<Int>()
            for (sbn in children) {
                if (sbn.notification.extras?.getBoolean(EXTRA_CONTENT_HIDDEN, false) == true) continue
                if (cancel(sbn.id)) cancelled += sbn.id
            }
            val tracked = synchronized(postedHere) { postedHere.toMap() }
            for ((id, here) in tracked) {
                if (!here.hidden && (id in cancelled || cancel(id))) cancelled += id
            }
            // Those posted with content by a process before this one, snoozed in the shade since (#2635).
            // One the system lists as posted hidden since is left: its list entry is stale.
            val listedHidden =
                children
                    .filter {
                        it.notification.extras?.getBoolean(
                            EXTRA_CONTENT_HIDDEN,
                            false,
                        ) == true
                    }.map { it.id }
            val kept = ContentPosts.entries(context, ContentPosts.Kind.MAIL) - listedHidden.toSet()
            for (id in kept.keys) {
                if (id in cancelled || cancel(id)) cancelled += id
            }
            ContentPosts.removeIfUnchanged(context, ContentPosts.Kind.MAIL, kept.filterKeys { it in cancelled })
            // A hidden post not listed after [LISTING_LAG_MS] was swiped away or tapped: forget it.
            val now = SystemClock.elapsedRealtime()
            val listedIds = children.map { it.id }.toSet()
            val stale =
                tracked.filter { (id, here) -> here.hidden && id !in listedIds && now - here.at >= LISTING_LAG_MS }
            synchronized(postedHere) { (cancelled + stale.keys).forEach { postedHere.remove(it) } }
            SnoozeNotifier.withdrawShownContent(context)
            // A child left: listed and not cancelled, or posted hidden by this process a moment ago, maybe not
            // listed yet.
            val justPosted = tracked.filter { (id, here) -> here.hidden && id !in cancelled && id !in stale }
            val left =
                children.filter { it.id !in cancelled }.mapNotNull { it.notification.group }.toSet() +
                    justPosted.values.map { groupKey(it.account) }
            val accounts =
                listed.filter(::isSummary).mapNotNull { accountOfChannel(it.notification.channelId) } +
                    tracked.values.map { it.account }
            for (account in accounts.toSet()) {
                if (groupKey(account) !in left) cancel(summaryId(account))
            }
        }

        /** Cancels this app's untagged notification [id]; false if the system refused. */
        private fun cancel(id: Int): Boolean =
            try {
                manager.cancel(id)
                true
            } catch (_: RuntimeException) {
                false
            }

        /** This app's notifications on a new-mail channel, untagged (snooze notices carry a tag). */
        private fun activeMail(): List<StatusBarNotification> =
            try {
                context
                    .getSystemService(NotificationManager::class.java)
                    ?.activeNotifications
                    .orEmpty()
                    .filter { it.tag == null && MAIL_CHANNEL.matches(it.notification.channelId.orEmpty()) }
            } catch (_: RuntimeException) {
                emptyList()
            }

        private fun isSummary(sbn: StatusBarNotification): Boolean =
            (sbn.notification.flags and android.app.Notification.FLAG_GROUP_SUMMARY) != 0

        private fun build(
            m: NewMailNotification,
            channel: String,
            group: String,
            hideContent: Boolean,
        ): android.app.Notification {
            val generic = context.getString(R.string.notify_new_message)
            val title = if (hideContent) generic else m.sender.ifBlank { m.accountEmail }
            val text =
                if (hideContent) {
                    m.accountEmail
                } else {
                    m.subject.ifBlank {
                        context.getString(
                            R.string.message_no_subject,
                        )
                    }
                }
            val public =
                NotificationCompat
                    .Builder(context, channel)
                    .setSmallIcon(R.drawable.ic_mc_mail)
                    .setContentTitle(generic)
                    .setContentText(m.accountEmail)
                    .build()
            val builder =
                NotificationCompat
                    .Builder(context, channel)
                    .setSmallIcon(R.drawable.ic_mc_mail)
                    .setContentTitle(title)
                    .setContentText(text)
                    .setWhen(m.receivedAt * 1_000)
                    .setShowWhen(true)
                    .setCategory(NotificationCompat.CATEGORY_EMAIL)
                    .setGroup(group)
                    .setAutoCancel(true)
                    .setOnlyAlertOnce(true)
                    .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
                    .setPublicVersion(public)
                    .setContentIntent(openIntent(m))
                    .addExtras(
                        Bundle().apply {
                            putLong(EXTRA_MESSAGE_ID, m.messageId)
                            putLong(EXTRA_ACCOUNT_ID, m.accountId)
                            putString(EXTRA_NOTIFY_KEY, m.key)
                            putBoolean(EXTRA_CONTENT_HIDDEN, hideContent)
                        },
                    )
            // Below Android 12 an action can't ask for the unlock, so hidden content gets none (#1467).
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S || !hideContent) {
                builder
                    .addAction(
                        action(
                            context.getString(R.string.notify_action_archive),
                            actionIntent(m, ACTION_ARCHIVE),
                            NotificationCompat.Action.SEMANTIC_ACTION_ARCHIVE,
                        ),
                    ).addAction(
                        action(
                            context.getString(R.string.notify_action_mark_read),
                            actionIntent(m, ACTION_MARK_READ),
                            NotificationCompat.Action.SEMANTIC_ACTION_MARK_AS_READ,
                        ),
                    )
            }
            return builder.build()
        }

        /** A button that changes the mailbox: on Android 12 and up it asks for the unlock first (#1467). */
        private fun action(
            label: String,
            intent: PendingIntent,
            semantic: Int,
        ): NotificationCompat.Action =
            NotificationCompat.Action
                .Builder(0, label, intent)
                .setAuthenticationRequired(true)
                .setSemanticAction(semantic)
                .setShowsUserInterface(false)
                .build()

        private fun summary(
            account: Long,
            email: String,
            channel: String,
            group: String,
            hideContent: Boolean,
        ): android.app.Notification =
            NotificationCompat
                .Builder(context, channel)
                .setSmallIcon(R.drawable.ic_mc_mail)
                .setContentTitle(context.getString(R.string.notify_new_message))
                .setContentText(email)
                .setSubText(if (hideContent) null else email)
                .setGroup(group)
                .setGroupSummary(true)
                .setAutoCancel(true)
                .setOnlyAlertOnce(true)
                .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
                .setContentIntent(openAppIntent(account))
                .build()

        private fun openIntent(m: NewMailNotification): PendingIntent {
            val intent =
                Intent(context, MainActivity::class.java)
                    .putExtra(EXTRA_ACCOUNT_ID, m.accountId)
                    .putExtra(EXTRA_MESSAGE_ID, m.messageId)
                    // CLEAR_TOP too: an existing MainActivity always gets the intent through onNewIntent; NEW_TASK and
                    // SINGLE_TOP alone may only bring the task to the front without handing it over (#926).
                    .addFlags(
                        Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP or
                            Intent.FLAG_ACTIVITY_CLEAR_TOP,
                    )
            return PendingIntent.getActivity(
                context,
                notificationId(m.messageId),
                intent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
        }

        private fun openAppIntent(account: Long): PendingIntent {
            val intent =
                Intent(context, MainActivity::class.java)
                    // The collapsed group's tap (#926): that account's inbox, not whatever folder was last open.
                    .putExtra(EXTRA_ACCOUNT_ID, account)
                    .putExtra(EXTRA_OPEN_INBOX, true)
                    // CLEAR_TOP too: an existing MainActivity always gets the intent through onNewIntent; NEW_TASK and
                    // SINGLE_TOP alone may only bring the task to the front without handing it over (#926).
                    .addFlags(
                        Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP or
                            Intent.FLAG_ACTIVITY_CLEAR_TOP,
                    )
            return PendingIntent.getActivity(
                context,
                summaryId(account),
                intent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
        }

        private fun actionIntent(
            m: NewMailNotification,
            action: String,
        ): PendingIntent {
            val intent =
                Intent(context, NotificationActionReceiver::class.java)
                    .setAction(action)
                    .putExtra(EXTRA_MESSAGE_ID, m.messageId)
            val request = notificationId(m.messageId) * 2 + if (action == ACTION_ARCHIVE) 0 else 1
            return PendingIntent.getBroadcast(
                context,
                request,
                intent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
        }

        private fun ensureChannel(
            account: Long,
            email: String,
        ): String = ensureChannel(context, account, email)

        /** Posts [notification]; false if the permission was revoked between the check and now. */
        @Suppress("MissingPermission") // allowed() is checked before every post
        private fun notify(
            id: Int,
            notification: android.app.Notification,
        ): Boolean {
            notifyHook?.let { return it(id, notification) }
            return try {
                manager.notify(id, notification)
                true
            } catch (_: SecurityException) {
                false
            }
        }

        companion object {
            const val ACTION_ARCHIVE = "app.mailcrane.notify.ARCHIVE"
            const val ACTION_MARK_READ = "app.mailcrane.notify.MARK_READ"
            private const val GROUP_CHANNELS = "accounts"

            /** The extra holding the key a take gave the notification's message (#1548). */
            private const val EXTRA_NOTIFY_KEY = "app.mailcrane.notify.KEY"

            /** Whether a notification was posted with hideContent, so shows no sender or Subject (#2581). */
            internal const val EXTRA_CONTENT_HIDDEN = "app.mailcrane.notify.CONTENT_HIDDEN"

            /** A notification this process posted: its account, and whether it was posted with hideContent. */
            private data class PostedHere(
                val account: Long,
                val hidden: Boolean,
                /** When it was posted, [SystemClock.elapsedRealtime]. */
                val at: Long,
            )

            /** How long the system may take to list a post (a notification assistant holds it about 200 ms). */
            private const val LISTING_LAG_MS = 5_000L

            /**
             * Every message notification this process posted, by id, until withdrawn here (#2633 review): what
             * [withdrawShownContent] cancels without the system listing it. Lost with the process; guarded by
             * itself.
             */
            private val postedHere = HashMap<Int, PostedHere>()

            /** Forgets every post this process made, for tests: [postedHere] outlives a test in its sandbox. */
            internal fun forgetPostsForTest() = synchronized(postedHere) { postedHere.clear() }

            /** The ids this process posted with content and has not withdrawn, for tests. */
            internal fun idsPostedWithContent(): Set<Int> =
                synchronized(postedHere) { postedHere.filterValues { !it.hidden }.keys.toSet() }

            /** The channels [channelId] makes: only their notifications are ever withdrawn (#1454). */
            private val MAIL_CHANNEL = Regex("mail-[0-9]+")

            /** The notification channel of [account]'s new mail; the account's settings page opens it (#775). */
            fun channelId(account: Long): String = "mail-$account"

            /** Creates [account]'s new-mail channel if needed and returns its id; the account page uses it too (#775). */
            fun ensureChannel(
                context: Context,
                account: Long,
                email: String,
            ): String {
                val id = channelId(account)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                    val system = context.getSystemService(NotificationManager::class.java)
                    system?.createNotificationChannelGroup(
                        NotificationChannelGroup(GROUP_CHANNELS, context.getString(R.string.notify_channel_group)),
                    )
                    val channel =
                        NotificationChannel(id, email, NotificationManager.IMPORTANCE_DEFAULT).apply {
                            description = context.getString(R.string.notify_channel_description)
                            group = GROUP_CHANNELS
                            lockscreenVisibility = android.app.Notification.VISIBILITY_PRIVATE
                        }
                    system?.createNotificationChannel(channel)
                }
                return id
            }

            /**
             * The account of new-mail channel [channelId], or null unless it is exactly `mail-` and digits that
             * fit a Long (#1439): `mail-check`, `mail--1` or an overflowing id is never an account's.
             */
            internal fun accountOfChannel(channelId: String?): Long? =
                channelId
                    ?.takeIf { MAIL_CHANNEL.matches(it) }
                    ?.removePrefix("mail-")
                    ?.toLongOrNull()

            /**
             * Cancels every notification, summaries included, on the new-mail channel of an account not in
             * [liveAccountIds] (#1324). Goes by the channel, not the extras, so notifications posted by older
             * builds go too. Needs no permission and never throws.
             */
            fun withdrawAccountsExcept(
                context: Context,
                liveAccountIds: Set<Long>,
            ) {
                val system = context.getSystemService(NotificationManager::class.java) ?: return
                val active =
                    try {
                        system.activeNotifications.orEmpty()
                    } catch (_: RuntimeException) {
                        return
                    }
                val withdrawn = mutableListOf<Int>()
                for (sbn in active) {
                    val account = accountOfChannel(sbn.notification.channelId) ?: continue
                    if (account in liveAccountIds) continue
                    try {
                        system.cancel(sbn.tag, sbn.id)
                        val summary = (sbn.notification.flags and android.app.Notification.FLAG_GROUP_SUMMARY) != 0
                        if (!summary) withdrawn += sbn.id
                    } catch (_: RuntimeException) {
                        // The system refused: the next start tries again, and nothing to log.
                    }
                }
                ContentPosts.remove(context, ContentPosts.Kind.MAIL, withdrawn)
            }

            /**
             * Deletes the new-mail channel of each account not in [liveAccountIds] (#1439), so a removed
             * account's address leaves the system's notification settings. Live accounts' channels keep
             * the user's settings, and every other channel, `mail-check` say, is left alone. With no account
             * left, the emptied "accounts" group goes too; [ensureChannel] makes it again. Never throws.
             */
            fun pruneChannels(
                context: Context,
                liveAccountIds: Set<Long>,
            ) {
                val system = context.getSystemService(NotificationManager::class.java) ?: return
                try {
                    for (channel in system.notificationChannels.orEmpty()) {
                        val account = accountOfChannel(channel.id) ?: continue
                        if (account !in liveAccountIds) system.deleteNotificationChannel(channel.id)
                    }
                    // Only with no account left: deleting a group deletes its channels, so a channel a new-mail
                    // post made meanwhile for a live account would go with it (#1594 self-review).
                    if (liveAccountIds.isEmpty()) {
                        val groupEmpty = system.notificationChannels.orEmpty().none { it.group == GROUP_CHANNELS }
                        val groupShown = system.notificationChannelGroups.orEmpty().any { it.id == GROUP_CHANNELS }
                        if (groupEmpty && groupShown) system.deleteNotificationChannelGroup(GROUP_CHANNELS)
                    }
                } catch (_: RuntimeException) {
                    // The system refused: the next start tries again, and nothing to log.
                }
            }

            // Message notifications use the message id; summaries live below zero.
            fun notificationId(messageId: Long): Int = (messageId and 0x3fffffff).toInt()

            internal fun summaryId(account: Long): Int = -1 - (account and 0x3fffffff).toInt()

            private fun groupKey(account: Long) = "app.mailcrane.mail.$account"
        }
    }
