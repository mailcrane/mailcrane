package app.mailcrane.settings

import app.mailcrane.core.AccountSettingsCore
import app.mailcrane.core.RecipientCheckSettings
import app.mailcrane.core.SettingsFailure
import app.mailcrane.ui.ViewModelsUnderTest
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

/** #3020: an account's own domains, the outside note's switch and the Reply all threshold, against a fake core. */
@OptIn(ExperimentalCoroutinesApi::class)
class RecipientChecksViewModelTest {
    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    private val views = ViewModelsUnderTest()

    @After
    fun tearDown() {
        try {
            views.clear()
        } finally {
            Dispatchers.resetMain()
        }
    }

    /** Saves as the core does: a domain is lower case with no dots at its ends; none goes back to the default. */
    private class Fake(
        var saved: RecipientCheckSettings = RecipientCheckSettings(listOf("corp.example"), true, true, 10u),
    ) : AccountSettingsCore by FakeSettings() {
        var readFails = false
        var saveFails: SettingsFailure? = null
        var noteFails = false
        val thresholds = mutableListOf<Int>()

        /** When set, each list save waits for it, as a slow disk would. */
        var gate: CompletableDeferred<Unit>? = null

        /** When set, the first switch write waits for it; later ones don't, so unserialised writes land out of order. */
        var noteGate: CompletableDeferred<Unit>? = null

        override suspend fun getRecipientChecks(accountId: Long): RecipientCheckSettings {
            if (readFails) throw SettingsFailure.Storage()
            return saved
        }

        override fun cleanOwnDomain(input: String): String? =
            input
                .trim()
                .trim('.')
                .lowercase()
                .takeIf { '.' in it && ' ' !in it && '@' !in it }

        override suspend fun setOwnDomains(
            accountId: Long,
            domains: List<String>?,
        ): RecipientCheckSettings {
            // The row is read back when the list write starts: a switch saved meanwhile isn't in it, as with the core.
            val readBack = saved
            gate?.await()
            saveFails?.let { throw it }
            val (list, isDefault) = if (domains == null) listOf("corp.example") to true else domains to false
            saved = saved.copy(ownDomains = list, ownDomainsDefault = isDefault)
            return readBack.copy(ownDomains = list, ownDomainsDefault = isDefault)
        }

        override suspend fun setOutsideNote(
            accountId: Long,
            on: Boolean,
        ) {
            noteGate?.let {
                noteGate = null
                it.await()
            }
            if (noteFails) throw SettingsFailure.Storage()
            saved = saved.copy(outsideNote = on)
        }

        override suspend fun setReplyAllThreshold(
            accountId: Long,
            threshold: Int,
        ) {
            thresholds += threshold
        }
    }

    private fun vm(core: Fake) = views.make(RecipientChecksViewModel::class) { RecipientChecksViewModel(core, 7) }

    @Test
    fun aSecondEditWhileTheFirstSavesKeepsBoth() {
        val core = Fake().apply { gate = CompletableDeferred() }
        val vm = vm(core)
        vm.onInput("a.example")
        vm.add()
        vm.onInput("b.example")
        vm.add()
        vm.remove("corp.example")
        core.gate!!.complete(Unit)
        assertEquals(listOf("a.example", "b.example"), core.saved.ownDomains)
        assertEquals(core.saved, vm.state.value.settings)
    }

    /** #3130 review: a list save that ends after a switch tap doesn't put the switch back. */
    @Test
    fun aSwitchTappedWhileTheListSavesStaysAsTapped() {
        val core = Fake().apply { gate = CompletableDeferred() }
        val vm = vm(core)
        vm.onInput("a.example")
        vm.add()
        vm.onOutsideNote(false)
        core.gate!!.complete(Unit)
        assertEquals(false, core.saved.outsideNote)
        assertEquals(core.saved, vm.state.value.settings)
    }

    /** #3130 review: quick taps are saved in turn, so the database keeps the last one, as shown. */
    @Test
    fun quickSwitchTapsAreSavedInTurn() {
        val core = Fake().apply { noteGate = CompletableDeferred() }
        val gate = core.noteGate!!
        val vm = vm(core)
        vm.onOutsideNote(false)
        vm.onOutsideNote(true)
        gate.complete(Unit)
        assertEquals(true, core.saved.outsideNote)
        assertEquals(
            true,
            vm.state.value.settings
                ?.outsideNote,
        )
    }

    /** A failed tap goes back to what was saved, not to the tap before it. */
    @Test
    fun aFailedTapGoesBackToTheSavedValue() {
        val core = Fake()
        val vm = vm(core)
        vm.onOutsideNote(false)
        core.noteFails = true
        vm.onOutsideNote(true)
        assertEquals(
            false,
            vm.state.value.settings
                ?.outsideNote,
        )
        assertEquals(false, core.saved.outsideNote)
    }

    @Test
    fun addsACleanedDomainAndRemovesOne() {
        val core = Fake()
        val vm = vm(core)
        vm.onInput("  Sales.Example. ")
        vm.add()
        assertEquals(
            listOf("corp.example", "sales.example"),
            vm.state.value.settings
                ?.ownDomains,
        )
        assertEquals("", vm.state.value.input)
        assertFalse(
            vm.state.value.settings!!
                .ownDomainsDefault,
        )
        vm.remove("corp.example")
        assertEquals(listOf("sales.example"), core.saved.ownDomains)
    }

    @Test
    fun aDuplicateIsNotAddedTwice() {
        val core = Fake()
        val vm = vm(core)
        vm.onInput("CORP.example")
        vm.add()
        assertEquals(
            listOf("corp.example"),
            vm.state.value.settings
                ?.ownDomains,
        )
        assertTrue("nothing saved", core.saved.ownDomainsDefault)
    }

    @Test
    fun notADomainIsSaidAndKept() {
        val vm = vm(Fake())
        vm.onInput("bob@corp.example")
        vm.add()
        assertEquals(OwnDomainError.NOT_A_DOMAIN, vm.state.value.error)
        assertEquals("bob@corp.example", vm.state.value.input)
        vm.onInput("corp")
        assertNull("typing clears it", vm.state.value.error)
    }

    @Test
    fun tooManyIsSaid() {
        val core = Fake().apply { saveFails = SettingsFailure.TooManyDomains() }
        val vm = vm(core)
        vm.onInput("one.example")
        vm.add()
        assertEquals(OwnDomainError.TOO_MANY, vm.state.value.error)
        assertEquals(
            listOf("corp.example"),
            vm.state.value.settings
                ?.ownDomains,
        )
    }

    @Test
    fun resetGoesBackToTheDefault() {
        val core = Fake(RecipientCheckSettings(listOf("a.example"), false, true, 10u))
        val vm = vm(core)
        vm.reset()
        assertEquals(
            listOf("corp.example"),
            vm.state.value.settings
                ?.ownDomains,
        )
        assertTrue(
            vm.state.value.settings!!
                .ownDomainsDefault,
        )
    }

    @Test
    fun theNoteSwitchIsSetBackWhenItCantBeSaved() {
        val core = Fake().apply { noteFails = true }
        val vm = vm(core)
        vm.onOutsideNote(false)
        assertEquals(
            true,
            vm.state.value.settings
                ?.outsideNote,
        )
    }

    @Test
    fun theThresholdIsSaved() {
        val core = Fake()
        val vm = vm(core)
        vm.onThreshold(0)
        assertEquals(listOf(0), core.thresholds)
        assertEquals(
            0u,
            vm.state.value.settings
                ?.replyAllThreshold,
        )
        vm.onThreshold(0)
        assertEquals("the same choice saves nothing", listOf(0), core.thresholds)
    }

    @Test
    fun anUnreadableAccountHidesTheRow() {
        val vm = vm(Fake().apply { readFails = true })
        assertTrue(vm.state.value.failed)
        assertNull(vm.state.value.settings)
    }
}
