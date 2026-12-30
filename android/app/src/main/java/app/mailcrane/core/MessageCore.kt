package app.mailcrane.core

import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.emptyFlow

/**
 * Reading one message through the core. An interface so the message screen can be tested with a
 * fake. Suspending calls run off the main thread and throw [SyncFailure] when they fail.
 */
interface MessageCore : BlockCore {
    /** What changed in the core, so a shown message can follow its snooze as a wake lands (#431). */
    val events: Flow<CoreEvent>
        get() = emptyFlow()

    /**
     * The message, ready to show. HTML is already sanitised and wrapped in a locked-down document;
     * remote images are left in only when [allowRemote]. Reads only the database.
     */
    suspend fun getMessage(
        messageId: Long,
        allowRemote: Boolean,
    ): MessageDetail

    /** Downloads the body once, for offline reading. Doesn't mark the message as read. */
    suspend fun fetchBody(messageId: Long)

    /** Marks the message as read, at once on this device and then on the server. */
    suspend fun markRead(messageId: Long)

    /**
     * Applies [action] to the message: the change shows at once and is sent to the server in the
     * background, retried while the app runs. Throws [ActionFailure] when it can't be applied (for
     * example [ActionFailure.NoArchiveFolder]); nothing is changed then.
     */
    suspend fun applyAction(
        messageId: Long,
        action: MessageAction,
    )

    /**
     * Like [applyAction], and with [undoable] the core holds the server change for the Undo window, so the list
     * can take it back (#640, #1008). No default: one that ignored [undoable] would offer an Undo that can't work.
     * @throws ActionFailure
     */
    suspend fun swipeAction(
        messageId: Long,
        action: MessageAction,
        undoable: Boolean,
    )

    /**
     * How many of [selection]'s messages a Delete would delete for good (they are in Trash already): the core
     * decides, not the app (#1008). @throws ActionFailure
     */
    suspend fun countDeletedForGood(selection: BulkSelection): Int

    /** How the message can be unsubscribed from, or null (M4-10). Reads only the database. */
    suspend fun unsubscribeOptions(messageId: Long): UnsubscribeInfo? = null

    /**
     * Sends the one-click unsubscribe request. Call only after the user confirmed. Says whether the sender
     * confirmed it or answered with a redirect, which isn't followed (#3161).
     * @throws UnsubscribeFailure
     */
    suspend fun oneClickUnsubscribe(messageId: Long): OneClickResult = throw UnsubscribeFailure.NotOffered()

    /**
     * Snoozes the message until [wakeAt] (Unix seconds): it leaves its folder at once and moves to the
     * Snoozed folder on the server in the background. A message already snoozed gets the new time.
     * @throws SnoozeFailure
     */
    suspend fun snooze(
        messageId: Long,
        wakeAt: Long,
    )

    /** Brings a snoozed message back now, without marking it unread. @throws SnoozeFailure */
    suspend fun unsnooze(messageId: Long)

    /**
     * [fetchBody], following a move (#748): when the message is gone from the server but a copy is stored in
     * another folder of its account, that copy's body is fetched and its id returned, to show instead. When the
     * copy is found but its body fails (offline, sign-in), the copy's id comes back with that failure, so Retry
     * loads the copy (#986). The core decides (AGENTS.md §9). @throws SyncFailure, MESSAGE_GONE when it's simply
     * gone
     */
    suspend fun fetchBodyFollowing(messageId: Long): FollowedBody {
        fetchBody(messageId)
        return FollowedBody(messageId, null, emptyList(), null)
    }

    /** The message's snooze, or null if it isn't snoozed. @throws SnoozeFailure */
    suspend fun snoozeInfo(messageId: Long): SnoozeInfo?

    /**
     * Writes attachment [partId] of the downloaded message into [destDir] under a safe name and returns
     * the file's path (M2-04). @throws AttachmentFailure
     */
    suspend fun saveAttachment(
        messageId: Long,
        partId: String,
        destDir: String,
    ): String = throw AttachmentFailure.NotFound()

    /**
     * Whether opening the attachment in another app asks first (#1264): the core decides, from the
     * sender's [name], the [savedName] the file was written under and the declared [mimeType]. An
     * interface call so JVM tests can fake it (they can't load the native library).
     */
    fun attachmentAsksFirst(
        name: String,
        savedName: String,
        mimeType: String,
    ): Boolean = true

    /**
     * Every inline image in this message's stored body, by Content-ID (#1377): one body read and one parse for all
     * of them. When two parts share an id, the first wins. Null when the body isn't downloaded. An image too large to
     * hand over with the others maps to null (#1377 review): [inlinePart] reads it alone. Blocking: called on the web
     * view's background thread.
     */
    fun inlineParts(messageId: Long): Map<String, InlinePart?>?

    /**
     * The inline image with Content-ID [contentId] from this message's stored body, or null: one body read and one
     * parse for this image alone. For an image [inlineParts] maps to null for its size. Blocking: called on the web
     * view's background thread.
     */
    fun inlinePart(
        messageId: Long,
        contentId: String,
    ): InlinePart?

    /**
     * The subject and the text the reader shows, for the reader's Share (#1407): the core cleans and cuts them. Null
     * when the body isn't downloaded or the message is gone. An OpenPGP message is decrypted through the core's opened
     * copy, as the reader's open does, but records no gossip keys: the reader's open did that. @throws SyncFailure
     */
    suspend fun shareText(messageId: Long): ShareText? = null

    /**
     * The message as one document for the reader's Print (#1407): the reader's own sanitised document, remote images
     * only when [allowRemote] (or the sender is trusted), with a header block on top in the app's words, [labels].
     * Null when the body isn't downloaded or the message is gone. Opens the message as the reader does (for an
     * OpenPGP message that includes the reader's own store writes). @throws SyncFailure
     */
    suspend fun printDocument(
        messageId: Long,
        allowRemote: Boolean,
        labels: PrintLabels,
    ): String? = null

    /**
     * The message left the screen (#1514): the core drops the decrypted copy it keeps while an encrypted
     * message is read, so its images and attachments aren't each decrypted again. Blocking but short;
     * harmless for a message that isn't kept.
     */
    fun closeMessage(messageId: Long) {}

    /**
     * Always loads images from [value], an address or a domain as [kind] says, for account [accountId] (#555). The
     * core saves whatever it is given, so pass only a value from [MessageDetail.imageTrustOffer]: the core offers
     * a sender there only when its mail passed authentication.
     * @throws TrustedImagesFailure
     */
    suspend fun trustImageSender(
        accountId: Long,
        kind: TrustKind,
        value: String,
    ): Unit = throw TrustedImagesFailure.Storage()
}
