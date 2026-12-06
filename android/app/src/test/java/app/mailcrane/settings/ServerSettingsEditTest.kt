package app.mailcrane.settings

import app.mailcrane.core.AccountDetails
import app.mailcrane.core.AccountDetailsCore
import app.mailcrane.core.AccountProtocol
import app.mailcrane.core.AccountServers
import app.mailcrane.core.AddAccountException
import app.mailcrane.core.ConnectionSecurity
import app.mailcrane.core.Field
import app.mailcrane.core.FieldError
import app.mailcrane.core.FieldProblem
import app.mailcrane.core.MailServer
import app.mailcrane.core.ServerConfig
import app.mailcrane.core.SignInKind
import app.mailcrane.ui.account.SetupError
import app.mailcrane.ui.account.SetupFailure
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/** One call to the engine's `update_account_servers`, as the view model made it. */
private data class UpdateCall(
    val accountId: Long,
    val incoming: ServerConfig,
    val outgoing: ServerConfig,
    val password: String?,
)

private class ServerCore : AccountDetailsCore {
    override suspend fun accountDetails(accountId: Long): AccountDetails = IMAP_DETAILS

    override suspend fun unsentCount(accountId: Long) = 0

    override fun defaultPort(
        protocol: MailServer,
        security: ConnectionSecurity,
    ): Int =
        when (protocol to security) {
            MailServer.IMAP to ConnectionSecurity.TLS -> 993
            MailServer.IMAP to ConnectionSecurity.START_TLS -> 143
            MailServer.SMTP to ConnectionSecurity.TLS -> 465
            else -> 587
        }
}

private class Servers : AccountServers {
    val calls = mutableListOf<UpdateCall>()
    var failure: Exception? = null

    /** When set, the check waits for it, as a slow server would. */
    var gate: CompletableDeferred<Unit>? = null

    override suspend fun updateServers(
        accountId: Long,
        incoming: ServerConfig,
        outgoing: ServerConfig,
        password: String?,
    ) {
        calls += UpdateCall(accountId, incoming, outgoing, password)
        gate?.await()
        failure?.let { throw it }
    }
}

/** Server settings edits an IMAP password account's servers (#1460). */
@OptIn(ExperimentalCoroutinesApi::class)
class ServerSettingsEditTest {
    private val core = ServerCore()
    private val servers = Servers()

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    private fun editor(details: AccountDetails = IMAP_DETAILS) =
        ServerEditViewModel(core, servers, 7).also { it.startEditing(details) }

    @Test
    fun onlyAnImapPasswordAccountCanBeEdited() {
        assertNull(IMAP_DETAILS.serversLocked())
        assertEquals(ServersLocked.OAUTH, IMAP_DETAILS.copy(signIn = SignInKind.OAUTH).serversLocked())
        assertEquals(
            ServersLocked.JMAP,
            IMAP_DETAILS.copy(protocol = AccountProtocol.JMAP, outgoing = null).serversLocked(),
        )
        assertEquals(ServersLocked.LOCAL, IMAP_DETAILS.copy(localOnly = true).serversLocked())
        // A locked account never opens the form.
        for (locked in listOf(
            IMAP_DETAILS.copy(signIn = SignInKind.OAUTH),
            IMAP_DETAILS.copy(protocol = AccountProtocol.JMAP, outgoing = null),
            IMAP_DETAILS.copy(localOnly = true),
        )) {
            assertFalse(editor(locked).state.value.editing)
        }
    }

    @Test
    fun theFormStartsFromTheSavedServersWithNoPassword() {
        val s = editor().state.value
        assertTrue(s.editing)
        assertEquals("imap.example.com", s.imapHost)
        assertEquals("993", s.imapPort)
        assertEquals(ConnectionSecurity.TLS, s.imapSecurity)
        assertEquals("smtp.example.com", s.smtpHost)
        assertEquals("587", s.smtpPort)
        assertEquals(ConnectionSecurity.START_TLS, s.smtpSecurity)
        assertEquals("", s.password)
        assertFalse(s.changed)
    }

    @Test
    fun aPortChangeSavesWithoutAPassword() {
        val vm = editor()
        vm.onImapSecurityChange(ConnectionSecurity.START_TLS)
        assertEquals("143", vm.state.value.imapPort)
        vm.save()
        assertEquals(
            listOf(
                UpdateCall(
                    7,
                    ServerConfig("imap.example.com", 143u, ConnectionSecurity.START_TLS),
                    ServerConfig("smtp.example.com", 587u, ConnectionSecurity.START_TLS),
                    null,
                ),
            ),
            servers.calls,
        )
        val s = vm.state.value
        assertTrue(s.saved)
        assertFalse(s.editing)
        assertFalse(s.checking)
    }

    @Test
    fun aTypedPortStaysWhenTheSecurityChanges() {
        val vm = editor()
        vm.onImapPortChange("10993")
        vm.onImapSecurityChange(ConnectionSecurity.START_TLS)
        assertEquals("10993", vm.state.value.imapPort)
        vm.onSmtpPortChange("")
        vm.onSmtpSecurityChange(ConnectionSecurity.TLS)
        assertEquals("465", vm.state.value.smtpPort)
        vm.onSmtpPortChange("25a87x")
        assertEquals("2587", vm.state.value.smtpPort)
    }

    @Test
    fun aHostChangeWithoutAPasswordIsRefusedBeforeAnyConnection() {
        val vm = editor()
        vm.onSmtpHostChange("mail.example.net")
        assertTrue(vm.state.value.hostChanged)
        vm.save()
        assertEquals(FieldProblem.EMPTY, vm.state.value.fieldErrors[Field.PASSWORD])
        assertTrue(servers.calls.isEmpty())
        // Typing clears it; the outgoing host alone needs no "download again" question.
        vm.onPasswordChange("secret")
        assertNull(vm.state.value.fieldErrors[Field.PASSWORD])
        vm.save()
        assertFalse(vm.state.value.confirmingNewServer)
        assertEquals("secret", servers.calls.single().password)
        assertEquals(
            "mail.example.net",
            servers.calls
                .single()
                .outgoing.host,
        )
    }

    @Test
    fun theSameHostInOtherCaseOrWithATrailingDotIsNoHostChange() {
        val vm = editor()
        vm.onImapHostChange(" IMAP.Example.com. ")
        assertFalse(vm.state.value.hostChanged)
        vm.save()
        assertFalse(vm.state.value.confirmingNewServer)
        assertNull(servers.calls.single().password)
        assertEquals(
            "IMAP.Example.com.",
            servers.calls
                .single()
                .incoming.host,
        )
    }

    @Test
    fun aNewIncomingServerAsksBeforeTheCheckAndTheCheckOnlyRunsOnYes() {
        val vm = editor()
        vm.onImapHostChange("imap.example.net")
        vm.onPasswordChange("secret")
        vm.save()
        assertTrue(vm.state.value.confirmingNewServer)
        assertTrue(servers.calls.isEmpty())
        vm.keepEditing()
        assertFalse(vm.state.value.confirmingNewServer)
        assertTrue(servers.calls.isEmpty())
        // Without the question showing, a confirmation does nothing.
        vm.confirmNewServer()
        assertTrue(servers.calls.isEmpty())

        vm.save()
        vm.confirmNewServer()
        assertEquals(
            "imap.example.net",
            servers.calls
                .single()
                .incoming.host,
        )
        assertEquals("secret", servers.calls.single().password)
        assertTrue(vm.state.value.saved)
    }

    @Test
    fun everyRefusalKeepsWhatWasTypedAndMovesNothing() {
        val cases =
            listOf(
                AddAccountException.CannotConnect(MailServer.IMAP) to
                    SetupError(SetupFailure.CANNOT_CONNECT, MailServer.IMAP),
                AddAccountException.TlsFailure(
                    MailServer.SMTP,
                ) to SetupError(SetupFailure.TLS_FAILURE, MailServer.SMTP),
                AddAccountException.StartTlsNotOffered(MailServer.IMAP) to
                    SetupError(SetupFailure.STARTTLS_NOT_OFFERED, MailServer.IMAP),
                AddAccountException.AuthFailed(
                    MailServer.SMTP,
                ) to SetupError(SetupFailure.AUTH_FAILED, MailServer.SMTP),
                AddAccountException.Timeout(MailServer.IMAP) to SetupError(SetupFailure.TIMEOUT, MailServer.IMAP),
                AddAccountException.SaveFailed() to SetupError(SetupFailure.SAVE_FAILED),
            )
        for ((failure, expected) in cases) {
            servers.failure = failure
            val vm = editor()
            vm.onImapPortChange("1143")
            vm.save()
            val s = vm.state.value
            assertEquals(expected, s.error)
            assertTrue(s.editing)
            assertFalse(s.checking)
            assertEquals("1143", s.imapPort)
            assertFalse(s.saved)
        }
    }

    @Test
    fun fieldErrorsFromTheCoreShowOnTheirFields() {
        servers.failure =
            AddAccountException.Invalid(listOf(FieldError(Field.SMTP_PORT, FieldProblem.PORT_OUT_OF_RANGE)))
        val vm = editor()
        vm.onSmtpPortChange("")
        vm.save()
        assertEquals(
            0u,
            servers.calls
                .single()
                .outgoing.port,
        )
        assertEquals(FieldProblem.PORT_OUT_OF_RANGE, vm.state.value.fieldErrors[Field.SMTP_PORT])
        assertNull(vm.state.value.error)
        assertFalse(vm.state.value.saved)
    }

    @Test
    fun anErrorOnADetailTheFormDoesntShowIsAGeneralError() {
        // #1747 review: the core checks the stored email, name and username too.
        for (field in listOf(Field.EMAIL, Field.DISPLAY_NAME, Field.USERNAME)) {
            servers.failure =
                AddAccountException.Invalid(
                    listOf(
                        FieldError(field, FieldProblem.INVALID_CHARACTERS),
                        FieldError(Field.IMAP_PORT, FieldProblem.PORT_OUT_OF_RANGE),
                    ),
                )
            val vm = editor()
            vm.onImapPortChange("1143")
            vm.save()
            val s = vm.state.value
            assertEquals(SetupError(SetupFailure.UNEXPECTED), s.error)
            assertEquals(mapOf(Field.IMAP_PORT to FieldProblem.PORT_OUT_OF_RANGE), s.fieldErrors)
            assertFalse(s.checking)
            assertTrue(s.editing)
            assertFalse(s.saved)
        }
    }

    @Test
    fun aSecondEditStartsFromTheServersJustSaved() {
        // #1747 review: the page's details are re-read after a save; Change may come first.
        val vm = editor()
        vm.onImapHostChange("imap.example.net")
        vm.onPasswordChange("secret")
        vm.save()
        vm.confirmNewServer()
        assertTrue(vm.state.value.saved)

        vm.startEditing(IMAP_DETAILS)
        val s = vm.state.value
        assertEquals("imap.example.net", s.imapHost)
        assertFalse(s.saved)
        // A port alone: no host change, no password, no new mailbox.
        vm.onImapPortChange("1993")
        assertFalse(vm.state.value.hostChanged)
        vm.save()
        assertFalse(vm.state.value.confirmingNewServer)
        val second = servers.calls.last()
        assertEquals(ServerConfig("imap.example.net", 1993u, ConnectionSecurity.TLS), second.incoming)
        assertNull(second.password)
    }

    @Test
    fun theSavedConfirmationIsClearedOnLeaving() {
        val vm = editor()
        vm.onImapPortChange("1143")
        vm.save()
        assertTrue(vm.state.value.saved)
        vm.leave()
        assertFalse(vm.state.value.saved)
    }

    @Test
    fun backAsksBeforeDroppingEditsAndClosesAnUntouchedForm() {
        val vm = editor()
        assertTrue(vm.onBack())
        assertFalse(vm.state.value.editing)
        // Not editing: Back is the screen's.
        assertFalse(vm.onBack())

        vm.startEditing(IMAP_DETAILS)
        vm.onPasswordChange("x")
        assertTrue(vm.onBack())
        assertTrue(vm.state.value.confirmingDiscard)
        assertTrue(vm.state.value.editing)
        vm.keepEditing()
        assertEquals("x", vm.state.value.password)
        vm.onBack()
        vm.discard()
        assertFalse(vm.state.value.editing)
        assertEquals("", vm.state.value.password)
        assertTrue(servers.calls.isEmpty())
    }

    @Test
    fun aCheckInProgressIsNotStartedTwiceNorDroppedByBack() {
        val gate = CompletableDeferred<Unit>()
        servers.gate = gate
        val vm = editor()
        vm.onImapPortChange("1143")
        vm.save()
        assertTrue(vm.state.value.checking)
        vm.save()
        vm.confirmNewServer()
        assertEquals(1, servers.calls.size)
        // Back leaves the screen (#1747 review): no question, and the check carries on.
        assertFalse(vm.onBack())
        assertFalse(vm.state.value.confirmingDiscard)
        vm.discard()
        vm.startEditing(IMAP_DETAILS)
        assertTrue(vm.state.value.checking)
        assertEquals("1143", vm.state.value.imapPort)
        gate.complete(Unit)
        assertTrue(vm.state.value.saved)
        assertFalse(vm.state.value.editing)
    }

    @Test
    fun savingAnUntouchedFormJustClosesIt() {
        val vm = editor()
        vm.save()
        assertTrue(servers.calls.isEmpty())
        assertFalse(vm.state.value.editing)
        assertFalse(vm.state.value.saved)
    }
}
