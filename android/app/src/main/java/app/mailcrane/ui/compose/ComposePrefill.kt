package app.mailcrane.ui.compose

import java.io.Serializable

/**
 * Open the compose screen with these fields filled in, for the user to check and send (for example an
 * unsubscribe email, M4-10). Never sent without the user. Serializable so it survives rotation.
 */
data class ComposePrefill(
    val to: String,
    val subject: String = "",
    val body: String = "",
    /**
     * The account to start From with (#1785): the message's own, for an unsubscribe email. Null starts with the
     * screen's account, as any new message does; one that can't send falls back as the picker does.
     */
    val accountId: Long? = null,
) : Serializable
