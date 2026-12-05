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
     * Which of the [shown] notifications, each named by its account and the key its take gave it, are
     * about mail known to be no longer new: read, deleted, moved out of the inbox or snoozed (#1454).
     * A key with no stored copy is never returned, as its folder may be downloaded again under new
     * rows (#1548); nor is anything past the first 500. @throws SyncFailure
     */
    suspend fun noLongerNew(shown: List<ShownNotification>): List<ShownNotification>

    /** A notification button: archive or mark read, like the same action in the app. */
    suspend fun applyAction(
        messageId: Long,
        action: MessageAction,
    )
}
