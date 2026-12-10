package app.mailcrane.settings

import android.app.Application
import androidx.compose.runtime.getValue
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import app.mailcrane.core.AccountSettingsCore
import app.mailcrane.core.SenderTrustChanges
import app.mailcrane.core.TrustKind
import app.mailcrane.core.TrustedImageSender
import app.mailcrane.core.TrustedImagesFailure
import app.mailcrane.ui.theme.MailcraneTheme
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
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The core's trusted image senders for the tests: a list in memory, by account. */
private class FakeTrustedSenders(
    initial: List<TrustedImageSender>,
) : AccountSettingsCore by FakeSettings() {
    val senders = initial.toMutableList()
    val removed = mutableListOf<Pair<Long, String>>()
    var listFails = false
    var removeFails = false

    override suspend fun listTrustedImageSenders(accountId: Long): List<TrustedImageSender> {
        if (listFails) throw TrustedImagesFailure.Storage()
        return senders.toList()
    }

    override suspend fun untrustImageSender(
        accountId: Long,
        kind: TrustKind,
        value: String,
    ) {
        if (removeFails) throw TrustedImagesFailure.Storage()
        removed += accountId to value
        senders.removeAll { it.kind == kind && it.value == value }
    }
}

private val ANA = TrustedImageSender(TrustKind.ADDRESS, "ana@example.org", 1)
private val SHOP = TrustedImageSender(TrustKind.DOMAIN, "shop.example", 2)

/** #555: the account page's trusted image senders, with remove and an empty state. */
@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class TrustedImageSendersTest {
    @get:Rule
    val compose = createComposeRule()

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    @Test
    fun theListIsTheAccountsTrustedSenders() {
        val vm = TrustedImageSendersViewModel(FakeTrustedSenders(listOf(ANA, SHOP)), SenderTrustChanges(), 7)
        assertEquals(TrustedImagesState(loaded = true, senders = listOf(ANA, SHOP)), vm.state.value)
    }

    @Test
    fun removingASenderStopsTrustingItAndTellsOpenMessages() {
        val core = FakeTrustedSenders(listOf(ANA, SHOP))
        val trust = SenderTrustChanges()
        val vm = TrustedImageSendersViewModel(core, trust, 7)
        vm.remove(ANA)
        assertEquals(listOf(7L to "ana@example.org"), core.removed)
        assertEquals(1L, trust.version.value)
        assertEquals(listOf(SHOP), vm.state.value.senders)
        assertNull(vm.state.value.removeFailed)
    }

    @Test
    fun aFailedRemovalKeepsTheSenderAndSaysSo() {
        val core = FakeTrustedSenders(listOf(ANA)).apply { removeFails = true }
        val trust = SenderTrustChanges()
        val vm = TrustedImageSendersViewModel(core, trust, 7)
        vm.remove(ANA)
        assertEquals(listOf(ANA), vm.state.value.senders)
        assertEquals("ana@example.org", vm.state.value.removeFailed)
        assertEquals(0L, trust.version.value)
    }

    @Test
    fun anUnreadableListSaysSo() {
        val vm =
            TrustedImageSendersViewModel(
                FakeTrustedSenders(emptyList()).apply { listFails = true },
                SenderTrustChanges(),
                7,
            )
        assertTrue(vm.state.value.loaded)
        assertTrue(vm.state.value.unreadable)
    }

    /** #555 review: a sender trusted elsewhere shows on the page, and a failed read is tried again then. */
    @Test
    fun aTrustChangeElsewhereReadsTheListAgain() {
        val core = FakeTrustedSenders(listOf(ANA)).apply { listFails = true }
        val trust = SenderTrustChanges()
        val vm = TrustedImageSendersViewModel(core, trust, 7)
        assertTrue(vm.state.value.unreadable)
        core.listFails = false
        core.senders += SHOP
        trust.changed()
        assertEquals(TrustedImagesState(loaded = true, senders = listOf(ANA, SHOP)), vm.state.value)
    }

    @Test
    fun theAccountPageRemovesAnEntryAndThenShowsTheEmptyState() {
        val core = FakeTrustedSenders(listOf(ANA))
        val vm = TrustedImageSendersViewModel(core, SenderTrustChanges(), 7)
        compose.setContent {
            MailcraneTheme {
                val state by vm.state.collectAsStateWithLifecycle()
                TrustedImageSendersContent(state, onRemove = vm::remove)
            }
        }
        compose.onNodeWithText("Trusted image senders").assertExists()
        compose.onNodeWithText("ana@example.org").assertExists()
        compose.onNodeWithText("This address").assertExists()
        compose.onNodeWithContentDescription("Remove ana@example.org").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("ana@example.org").assertDoesNotExist()
        compose.onNodeWithText("No trusted senders yet", substring = true).assertExists()
        assertFalse(core.senders.contains(ANA))
    }

    @Test
    fun aDomainEntrySaysItCoversTheWholeDomain() {
        compose.setContent {
            MailcraneTheme { TrustedImageSendersContent(TrustedImagesState(loaded = true, senders = listOf(SHOP))) {} }
        }
        compose.onNodeWithText("shop.example").assertExists()
        compose.onNodeWithText("Anyone at this domain").assertExists()
    }
}
