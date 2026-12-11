package app.mailcrane.ui.compose

import java.io.Serializable

/**
 * Open the compose screen with these fields filled in, for the user to check and send (for example an
 * unsubscribe email, M4-10, or a share or mail link from another app, #1341). Never sent without the user.
 * Serializable so it survives rotation; it holds no file contents, only links, so it stays small.
 */
data class ComposePrefill(
    /** Every To address, separated by commas; each becomes its own chip. */
    val to: String,
    val subject: String = "",
    val body: String = "",
    /**
     * The account to start From with (#1785): the message's own, for an unsubscribe email. Null starts with the
     * screen's account, as any new message does; one that can't send falls back as the picker does.
     */
    val accountId: Long? = null,
    /** Cc addresses (#1341): shown expanded when there are any, so nothing goes out unseen. */
    val cc: List<String> = emptyList(),
    /** Bcc addresses (#1341): shown expanded when there are any, so nothing goes out unseen. */
    val bcc: List<String> = emptyList(),
    /** Files shared by another app (#1341), as `content://` links, never their bytes; read once Compose opens. */
    val attachments: List<String> = emptyList(),
    /**
     * Whether the account's signature goes in (#1341): true for a share or a mail link, a message to a person;
     * false, the default, for a message to a machine such as an unsubscribe email.
     */
    val signature: Boolean = false,
    /** The shared text was cut to the limit (#1341); the user is told. */
    val textCut: Boolean = false,
) : Serializable
