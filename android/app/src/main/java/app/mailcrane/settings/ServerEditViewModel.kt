package app.mailcrane.settings

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import app.mailcrane.core.AccountDetails
import app.mailcrane.core.AccountDetailsCore
import app.mailcrane.core.AccountProtocol
import app.mailcrane.core.AccountServers
import app.mailcrane.core.AddAccountException
import app.mailcrane.core.ConnectionSecurity
import app.mailcrane.core.Field
import app.mailcrane.core.FieldProblem
import app.mailcrane.core.MailServer
import app.mailcrane.core.ServerConfig
import app.mailcrane.core.SignInKind
import app.mailcrane.ui.account.SetupError
import app.mailcrane.ui.account.SetupFailure
import app.mailcrane.ui.account.toSetupError
import dagger.assisted.Assisted
import dagger.assisted.AssistedFactory
import dagger.assisted.AssistedInject
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** Why an account's servers stay read-only (#1460), for the line that says so. */
enum class ServersLocked {
    /** The provider sets them, and its token must never go to a host typed here. */
    OAUTH,

    /** A JMAP account's session URL is a different setting. */
    JMAP,

    /** A local-only account (#289) has no server. */
    LOCAL,
}

/** Whether Server settings can edit this account (#1460): an IMAP account that signs in with a password. */
internal fun AccountDetails.serversLocked(): ServersLocked? =
    when {
        localOnly -> ServersLocked.LOCAL
        protocol == AccountProtocol.JMAP || outgoing == null -> ServersLocked.JMAP
        signIn == SignInKind.OAUTH -> ServersLocked.OAUTH
        else -> null
    }

/** The core's rule for "the same server": trimmed, ignoring case and a trailing dot. */
internal fun sameHost(
    a: String,
    b: String,
): Boolean {
    fun norm(s: String) = s.trim().trimEnd('.').lowercase()
    return norm(a) == norm(b)
}

/**
 * The Server settings edit form (#1460). Holds what was typed, so nothing is lost on a refusal. Never holds the
 * saved password: [password] is only what the user typed.
 */
data class ServerEditState(
    /** The servers the form started from, as read when editing began. */
    val original: AccountDetails? = null,
    val editing: Boolean = false,
    val imapHost: String = "",
    val imapPort: String = "",
    val imapSecurity: ConnectionSecurity = ConnectionSecurity.TLS,
    val smtpHost: String = "",
    val smtpPort: String = "",
    val smtpSecurity: ConnectionSecurity = ConnectionSecurity.TLS,
    val password: String = "",
    val passwordVisible: Boolean = false,
    val checking: Boolean = false,
    val fieldErrors: Map<Field, FieldProblem> = emptyMap(),
    val error: SetupError? = null,
    /** Asking before a new incoming server downloads the mail again (P7). */
    val confirmingNewServer: Boolean = false,
    /** Asking before Back drops the edits (P7). */
    val confirmingDiscard: Boolean = false,
    /** Saved since the form last opened or the page was left: the page re-reads the details and says so. */
    val saved: Boolean = false,
) {
    /** The incoming host differs from the saved one: a new mailbox, downloaded again. */
    val incomingHostChanged: Boolean
        get() = original != null && !sameHost(imapHost, original.incoming.host)

    /** Either host differs from the saved one: the password must be typed again. */
    val hostChanged: Boolean
        get() =
            original != null &&
                (incomingHostChanged || !sameHost(smtpHost, original.outgoing?.host.orEmpty()))

    /** Anything differs from what the form started from, a typed password included. */
    val changed: Boolean
        get() {
            val o = original ?: return false
            val out = o.outgoing
            return imapHost != o.incoming.host ||
                imapPort != o.incoming.port.toString() ||
                imapSecurity != o.incoming.security ||
                smtpHost != out?.host.orEmpty() ||
                smtpPort != out?.port?.toString().orEmpty() ||
                smtpSecurity != (out?.security ?: ConnectionSecurity.TLS) ||
                password.isNotEmpty()
        }
}

/**
 * Edits one account's servers (#1460). The core checks the new servers and saves them, all or nothing, and moves
 * the account's connections; the screen only shows the result. A check keeps running if the screen goes, and Back
 * can't drop the form under it.
 */
@HiltViewModel(assistedFactory = ServerEditViewModel.Factory::class)
class ServerEditViewModel
    @AssistedInject
    constructor(
        private val core: AccountDetailsCore,
        private val servers: AccountServers,
        @Assisted private val accountId: Long,
    ) : ViewModel() {
        @AssistedFactory
        interface Factory {
            fun create(accountId: Long): ServerEditViewModel
        }

        private val _state = MutableStateFlow(ServerEditState())
        val state: StateFlow<ServerEditState> = _state.asStateFlow()

        /**
         * The servers this view model last saved. Only it changes them, so they are newer than any details read
         * before the page's refresh finished (#1747 review): a second edit starts from them, never from the old ones.
         */
        private var lastSaved: AccountDetails? = null

        /**
         * Opens the form on [given]'s servers (or the ones just saved), with an empty password. Only for an editable
         * account.
         */
        fun startEditing(given: AccountDetails) {
            if (given.serversLocked() != null || _state.value.checking) return
            val details = lastSaved ?: given
            val out = details.outgoing ?: return
            _state.value =
                ServerEditState(
                    original = details,
                    editing = true,
                    imapHost = details.incoming.host,
                    imapPort = details.incoming.port.toString(),
                    imapSecurity = details.incoming.security,
                    smtpHost = out.host,
                    smtpPort = out.port.toString(),
                    smtpSecurity = out.security,
                )
        }

        fun onImapHostChange(value: String) = edit(Field.IMAP_HOST) { copy(imapHost = value) }

        fun onImapPortChange(value: String) = edit(Field.IMAP_PORT) { copy(imapPort = digits(value)) }

        fun onSmtpHostChange(value: String) = edit(Field.SMTP_HOST) { copy(smtpHost = value) }

        fun onSmtpPortChange(value: String) = edit(Field.SMTP_PORT) { copy(smtpPort = digits(value)) }

        fun onPasswordChange(value: String) = edit(Field.PASSWORD) { copy(password = value) }

        fun onTogglePasswordVisible() = _state.update { it.copy(passwordVisible = !it.passwordVisible) }

        /** A new security fills in its usual port, only when the port was the old choice's usual one (P9). */
        fun onImapSecurityChange(value: ConnectionSecurity) =
            edit(Field.IMAP_PORT) {
                copy(imapSecurity = value, imapPort = portFor(MailServer.IMAP, imapPort, imapSecurity, value))
            }

        fun onSmtpSecurityChange(value: ConnectionSecurity) =
            edit(Field.SMTP_PORT) {
                copy(smtpSecurity = value, smtpPort = portFor(MailServer.SMTP, smtpPort, smtpSecurity, value))
            }

        /**
         * Back: closes the form, asking first when something was typed (P7). Returns whether the form handled it;
         * false means the screen itself should close. During a check the screen closes too: the check finishes on its
         * own, and its result shows when the page opens again.
         */
        fun onBack(): Boolean {
            val s = _state.value
            return when {
                !s.editing -> false
                s.checking -> false
                s.changed -> {
                    _state.update { it.copy(confirmingDiscard = true) }
                    true
                }
                else -> {
                    discard()
                    true
                }
            }
        }

        /** Drops the edits and shows the saved servers again. Not during a check, whose result is still to come. */
        fun discard() =
            _state.update {
                if (it.checking) it.copy(confirmingDiscard = false) else ServerEditState(original = it.original)
            }

        fun keepEditing() = _state.update { it.copy(confirmingDiscard = false, confirmingNewServer = false) }

        /** The page was left: the saved confirmation has been seen, and doesn't show on a later visit. */
        fun leave() = _state.update { it.copy(saved = false) }

        /**
         * Check and save. A host change without a password is refused here before any connection (the core refuses
         * it too); a new incoming host asks first, as the mail is downloaded again.
         */
        fun save() {
            val s = _state.value
            if (!s.editing || s.checking) return
            // Nothing to check: the form just closes, and nothing reconnects.
            if (!s.changed) return discard()
            if (s.hostChanged && s.password.isEmpty()) {
                _state.update { it.copy(fieldErrors = it.fieldErrors + (Field.PASSWORD to FieldProblem.EMPTY)) }
                return
            }
            if (s.incomingHostChanged && !s.confirmingNewServer) {
                _state.update { it.copy(confirmingNewServer = true) }
                return
            }
            check()
        }

        /** The user agreed to download the mail again from the new incoming server. */
        fun confirmNewServer() {
            val s = _state.value
            if (!s.confirmingNewServer || s.checking) return
            check()
        }

        private fun check() {
            val s = _state.value
            val incoming = ServerConfig(s.imapHost.trim(), s.imapPort.toPort(), s.imapSecurity)
            val outgoing = ServerConfig(s.smtpHost.trim(), s.smtpPort.toPort(), s.smtpSecurity)
            val password = s.password.ifEmpty { null }
            _state.update {
                it.copy(
                    checking = true,
                    error = null,
                    fieldErrors = emptyMap(),
                    confirmingNewServer = false,
                    confirmingDiscard = false,
                )
            }
            viewModelScope.launch {
                // Not cancelled with the screen: the result still reaches the form.
                withContext(NonCancellable) {
                    try {
                        servers.updateServers(accountId, incoming, outgoing, password)
                    } catch (e: CancellationException) {
                        throw e
                    } catch (e: AddAccountException.Invalid) {
                        val shown = e.errors.filter { it.field in FORM_FIELDS }
                        _state.update { st ->
                            st.copy(
                                checking = false,
                                fieldErrors = shown.associate { it.field to it.problem },
                                // A stored detail the form doesn't show (an account added under older rules, #1747
                                // review): said above the form, never a silent stop.
                                error = if (shown.size < e.errors.size) SetupError(SetupFailure.UNEXPECTED) else null,
                            )
                        }
                        return@withContext
                    } catch (e: Exception) {
                        _state.update { it.copy(checking = false, error = e.toSetupError()) }
                        return@withContext
                    }
                    val saved = s.original?.copy(incoming = incoming, outgoing = outgoing)
                    lastSaved = saved ?: lastSaved
                    _state.update { ServerEditState(original = saved, saved = true) }
                }
            }
        }

        private fun edit(
            field: Field,
            change: ServerEditState.() -> ServerEditState,
        ) = _state.update { it.change().copy(fieldErrors = it.fieldErrors - field, error = null) }

        private fun portFor(
            protocol: MailServer,
            port: String,
            old: ConnectionSecurity,
            new: ConnectionSecurity,
        ): String {
            val oldDefault = runCatching { core.defaultPort(protocol, old).toString() }.getOrNull()
            if (port.isNotEmpty() && port != oldDefault) return port
            return runCatching { core.defaultPort(protocol, new).toString() }.getOrDefault(port)
        }

        private fun digits(value: String) = value.filter { it.isDigit() }.take(5)
    }

/** The fields the form shows; the core's errors on any other are a general error. */
private val FORM_FIELDS = setOf(Field.IMAP_HOST, Field.IMAP_PORT, Field.SMTP_HOST, Field.SMTP_PORT, Field.PASSWORD)

/** Ports that are empty or not a number reach the core as 0, which it reports as out of range. */
private fun String.toPort(): UInt = toUIntOrNull() ?: 0u
