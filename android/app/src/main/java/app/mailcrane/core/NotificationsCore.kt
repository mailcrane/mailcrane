package app.mailcrane.core

/**
 * New-mail notifications from the core (M4-05). The core decides which messages deserve one and
 * remembers them: a message is returned on every take until [ackNewMail] (at most 3 times), and
 * never after it (#1350).
 */
interface NotificationsCore {
    /** New mail from what is stored now; no network. */
    suspend fun takeNewMail(): List<NewMailNotification>

    /**
     * Syncs every inbox, stopping before [deadlineSeconds]. Takes nothing: the caller takes the new mail
     * afterwards ([takeNewMail]), so a take never waits for a sync (#1350).
     */
    suspend fun backgroundSync(deadlineSeconds: Int)

    /**
     * Acknowledges [mail] a take returned, once it is notified or deliberately not (the app is on screen,
     * notifications are off): no take returns it again, even if its message was moved or downloaded
     * again since. Unknown mail is ignored. @throws SyncFailure
     */
    suspend fun ackNewMail(mail: List<NewMailNotification>)

    /**
     * Which of [messageIds] still deserve their notification: unread, visible, not snoozed and in
     * their account's inbox (#1454). Unknown ids are left out; past the first 500, ids are kept
     * unchecked. @throws SyncFailure
     */
    suspend fun stillNew(messageIds: List<Long>): List<Long>

    /** A notification button: archive or mark read, like the same action in the app. */
    suspend fun applyAction(
        messageId: Long,
        action: MessageAction,
    )
}
