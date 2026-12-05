package app.mailcrane.ui.account

import app.mailcrane.core.AddAccountException
import app.mailcrane.core.ConnectionSecurity
import app.mailcrane.core.DiscoverException
import app.mailcrane.core.DiscoveredJmapSettings
import app.mailcrane.core.DiscoveredSettings
import app.mailcrane.core.Field
import app.mailcrane.core.FieldProblem
import app.mailcrane.core.JmapAccountSetup
import app.mailcrane.core.JmapSettingsSource
import app.mailcrane.core.MailServer
import app.mailcrane.core.MailcraneCore
import app.mailcrane.core.ManualAccountConfig
import app.mailcrane.core.ServerConfig
import app.mailcrane.core.SettingsSource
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

/** Automatic setup (M1-15): email first, then confirm or fall through to the form. */
@OptIn(ExperimentalCoroutinesApi::class)
class AutoSetupViewModelTest {
    private class FakeCore(
        private val discovered: () -> List<DiscoveredSettings>,
        private val added: () -> Long = { 7 },
        private val jmap: () -> DiscoveredJmapSettings? = { null },
    ) : MailcraneCore {
        val looked = mutableListOf<String>()
        val lookedJmap = mutableListOf<String>()
        var lastConfig: ManualAccountConfig? = null
        var lastJmap: JmapAccountSetup? = null
        var lastPassword: String? = null

        override fun hello() = ""

        override fun defaultPort(
            protocol: MailServer,
            security: ConnectionSecurity,
        ) = if (protocol == MailServer.IMAP) 993 else 465

        override suspend fun discoverSettings(email: String): List<DiscoveredSettings> {
            looked += email
            return discovered()
        }

        override suspend fun discoverJmap(email: String): DiscoveredJmapSettings? {
            lookedJmap += email
            return jmap()
        }

        override suspend fun addAccountJmap(
            setup: JmapAccountSetup,
            password: String,
        ): Long {
            lastJmap = setup
            lastPassword = password
            return added()
        }

        override suspend fun addAccountManual(
            config: ManualAccountConfig,
            password: String,
        ): Long {
            lastConfig = config
            lastPassword = password
            return added()
        }
    }

    private val found =
        DiscoveredSettings(
            source = SettingsSource.AUTOCONFIG,
            sourceDomain = "example.org",
            providerName = "Example Mail",
            imap = ServerConfig("imap.example.org", 993u, ConnectionSecurity.TLS),
            smtp = ServerConfig("smtp.example.org", 587u, ConnectionSecurity.START_TLS),
            username = "ana@example.org",
        )

    private val foundJmap =
        DiscoveredJmapSettings(
            sessionUrl = "https://example.org/jmap/session",
            host = "example.org",
            source = JmapSettingsSource.WELL_KNOWN,
        )

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    private fun ManualSetupViewModel.typeCredentials() {
        onEmailChange(" ana@example.org ")
        onPasswordChange("app-password")
    }

    @Test
    fun startsOnTheEmailStep() {
        val vm = ManualSetupViewModel(FakeCore({ emptyList() }))
        assertEquals(SetupStep.EMAIL, vm.state.value.step)
    }

    @Test
    fun foundSettingsFillTheFormAndShowForConfirmation() {
        val core = FakeCore({ listOf(found) })
        val vm = ManualSetupViewModel(core)
        vm.typeCredentials()
        vm.discover()
        val s = vm.state.value
        assertEquals(listOf("ana@example.org"), core.looked)
        assertEquals(SetupStep.CONFIRM, s.step)
        assertEquals(found, s.found)
        assertEquals("smtp.example.org", s.smtpHost)
        assertEquals("587", s.smtpPort)
        assertEquals(ConnectionSecurity.START_TLS, s.smtpSecurity)
        assertFalse(s.discovering)

        vm.submit()
        assertEquals(7L, vm.state.value.addedAccountId)
        assertEquals("imap.example.org", core.lastConfig?.imap?.host)
        assertEquals("ana@example.org", core.lastConfig?.username)
        assertEquals("app-password", core.lastPassword)
    }

    @Test
    fun withGoogleSignInContinueNeedsNoPasswordAndTheConfirmStepAsksForIt() {
        // #939 review: a Workspace user mustn't type a password (maybe their Google one) just to reach the
        // Google offer; the password path asks for it on the confirm step instead.
        val core = FakeCore({ listOf(found) })
        val vm = ManualSetupViewModel(core, googleSignIn = true)
        vm.onEmailChange("ana@example.org")
        vm.discover()
        assertEquals(SetupStep.CONFIRM, vm.state.value.step)
        vm.submit()
        assertEquals(mapOf(Field.PASSWORD to FieldProblem.EMPTY), vm.state.value.fieldErrors)
        assertEquals(SetupStep.CONFIRM, vm.state.value.step)
        assertEquals(null, core.lastPassword)
        vm.onPasswordChange("app-password")
        vm.submit()
        assertEquals("app-password", core.lastPassword)
    }

    @Test
    fun editSettingsOpensTheFilledForm() {
        val vm = ManualSetupViewModel(FakeCore({ listOf(found) }))
        vm.typeCredentials()
        vm.discover()
        vm.editSettings()
        assertEquals(SetupStep.MANUAL, vm.state.value.step)
        assertEquals("imap.example.org", vm.state.value.imapHost)
    }

    @Test
    fun nothingFoundFallsThroughToTheFormWithANote() {
        val vm = ManualSetupViewModel(FakeCore({ throw DiscoverException.NotFound() }))
        vm.typeCredentials()
        vm.discover()
        val s = vm.state.value
        assertEquals(SetupStep.MANUAL, s.step)
        assertEquals(DiscoveryNote.NOT_FOUND, s.discoveryNote)
        assertEquals("ana@example.org", s.username)
        assertEquals("app-password", s.password)
    }

    @Test
    fun aTimeoutAndUnexpectedErrorsAlsoFallThrough() {
        val slow = ManualSetupViewModel(FakeCore({ throw DiscoverException.Timeout() }))
        slow.typeCredentials()
        slow.discover()
        assertEquals(DiscoveryNote.TIMED_OUT, slow.state.value.discoveryNote)
        val broken = ManualSetupViewModel(FakeCore({ throw IllegalStateException("boom") }))
        broken.typeCredentials()
        broken.discover()
        assertEquals(SetupStep.MANUAL, broken.state.value.step)
        assertEquals(DiscoveryNote.NOT_FOUND, broken.state.value.discoveryNote)
    }

    @Test
    fun missingAddressOrPasswordIsCaughtBeforeLookingUp() {
        val core = FakeCore({ listOf(found) })
        val vm = ManualSetupViewModel(core)
        vm.onEmailChange("not an address")
        vm.discover()
        assertEquals(FieldProblem.MALFORMED_EMAIL, vm.state.value.fieldErrors[Field.EMAIL])
        assertEquals(FieldProblem.EMPTY, vm.state.value.fieldErrors[Field.PASSWORD])
        assertEquals(SetupStep.EMAIL, vm.state.value.step)
        assertEquals(emptyList<String>(), core.looked)
    }

    @Test
    fun setUpManuallySkipsTheLookup() {
        val core = FakeCore({ listOf(found) })
        val vm = ManualSetupViewModel(core)
        vm.onEmailChange("ana@example.org")
        vm.setUpManually()
        assertEquals(SetupStep.MANUAL, vm.state.value.step)
        assertEquals("ana@example.org", vm.state.value.username)
        assertNull(vm.state.value.discoveryNote)
        assertEquals(emptyList<String>(), core.looked)
    }

    @Test
    fun aLoginFailureStaysOnConfirmWithTheError() {
        val vm =
            ManualSetupViewModel(
                FakeCore({ listOf(found) }, { throw AddAccountException.AuthFailed(MailServer.IMAP) }),
            )
        vm.typeCredentials()
        vm.discover()
        vm.submit()
        assertEquals(SetupStep.CONFIRM, vm.state.value.step)
        assertEquals(SetupError(SetupFailure.AUTH_FAILED, MailServer.IMAP), vm.state.value.error)
    }

    @Test
    fun jmapAndImapFoundOffersJmapFirstAndImapStaysSelectable() {
        // #1652: JMAP chosen, its session URL in the JMAP server field; IMAP filled in beneath.
        val core = FakeCore({ listOf(found) }, jmap = { foundJmap })
        val vm = ManualSetupViewModel(core)
        vm.typeCredentials()
        vm.discover()
        val s = vm.state.value
        assertEquals(listOf("ana@example.org"), core.lookedJmap)
        assertEquals(SetupStep.CONFIRM, s.step)
        assertEquals(foundJmap, s.foundJmap)
        assertEquals(found, s.found)
        assertTrue(s.jmap)
        assertEquals("https://example.org/jmap/session", s.jmapServer)
        assertEquals("imap.example.org", s.imapHost)

        vm.submit()
        assertEquals("https://example.org/jmap/session", core.lastJmap?.server)
        assertEquals("ana@example.org", core.lastJmap?.username)
        assertEquals("app-password", core.lastPassword)
        assertNull(core.lastConfig)

        // Picking IMAP instead logs in there.
        val imap = FakeCore({ listOf(found) }, jmap = { foundJmap })
        val other = ManualSetupViewModel(imap)
        other.typeCredentials()
        other.discover()
        other.onJmapChange(false)
        other.submit()
        assertEquals("imap.example.org", imap.lastConfig?.imap?.host)
        assertNull(imap.lastJmap)
    }

    @Test
    fun jmapAloneShowsOnlyJmap() {
        val core = FakeCore({ throw DiscoverException.NotFound() }, jmap = { foundJmap })
        val vm = ManualSetupViewModel(core)
        vm.typeCredentials()
        vm.discover()
        val s = vm.state.value
        assertEquals(SetupStep.CONFIRM, s.step)
        assertNull(s.found)
        assertNull(s.discoveryNote)
        assertTrue(s.jmap)
        assertEquals("ana@example.org", s.username)
        vm.submit()
        assertEquals("https://example.org/jmap/session", core.lastJmap?.server)
    }

    @Test
    fun jmapLogsInWithTheAddressAndImapWithItsFoundUsername() {
        // #1652 self-review: an IMAP source may name a username that isn't the address.
        val core = FakeCore({ listOf(found.copy(username = "ana")) }, jmap = { foundJmap })
        val vm = ManualSetupViewModel(core)
        vm.typeCredentials()
        vm.discover()
        assertEquals("ana@example.org", vm.state.value.username)
        vm.onJmapChange(false)
        assertEquals("ana", vm.state.value.username)
        vm.onJmapChange(true)
        vm.submit()
        assertEquals("ana@example.org", core.lastJmap?.username)

        val imap = FakeCore({ listOf(found.copy(username = "ana")) }, jmap = { foundJmap })
        val other = ManualSetupViewModel(imap)
        other.typeCredentials()
        other.discover()
        other.onJmapChange(false)
        other.submit()
        assertEquals("ana", imap.lastConfig?.username)
    }

    @Test
    fun mailGoogleHandlesKeepsImapChosenWithJmapOffered() {
        // Google serves no JMAP: a 401 from the domain's website mustn't hide the Google sign-in.
        val core = FakeCore({ listOf(found.copy(handledByGoogle = true)) }, jmap = { foundJmap })
        val vm = ManualSetupViewModel(core, googleSignIn = true)
        vm.onEmailChange("ana@example.org")
        vm.discover()
        val s = vm.state.value
        assertEquals(SetupStep.CONFIRM, s.step)
        assertEquals(foundJmap, s.foundJmap)
        assertFalse(s.jmap)
    }

    @Test
    fun noJmapBehavesAsBefore() {
        // A failed JMAP lookup is no JMAP: IMAP setup goes on as before.
        val core = FakeCore({ listOf(found) }, jmap = { throw IllegalStateException("boom") })
        val vm = ManualSetupViewModel(core)
        vm.typeCredentials()
        vm.discover()
        val s = vm.state.value
        assertEquals(SetupStep.CONFIRM, s.step)
        assertNull(s.foundJmap)
        assertFalse(s.jmap)
        vm.submit()
        assertEquals("imap.example.org", core.lastConfig?.imap?.host)

        val none = ManualSetupViewModel(FakeCore({ throw DiscoverException.NotFound() }))
        none.typeCredentials()
        none.discover()
        assertEquals(SetupStep.MANUAL, none.state.value.step)
        assertEquals(DiscoveryNote.NOT_FOUND, none.state.value.discoveryNote)
        assertFalse(none.state.value.jmap)
    }
}
