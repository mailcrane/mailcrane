package app.mailcrane.settings

import android.app.Application
import app.mailcrane.core.PgpFailure
import app.mailcrane.security.AppLock
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** An account's Prefer encryption and Require screen lock to decrypt (#529): a cancelled unlock changes nothing. */
@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class PgpEncryptionViewModelTest {
    private val core = FakePgpCore()

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    private fun viewModel() = PgpEncryptionViewModel(core, AppLock(FakeAppSettings()), 1)

    @Test
    fun readsBothSettings() {
        core.prefer[1] = true
        core.screenLock[1] = true
        val state = viewModel().state.value
        assertEquals(true, state.preferEncrypt)
        assertEquals(true, state.screenLock)
    }

    @Test
    fun preferEncryptIsSavedAndSetBackWhenItCantBe() {
        val vm = viewModel()
        vm.setPreferEncrypt(true)
        assertEquals(true, core.prefer[1])
        assertEquals(true, vm.state.value.preferEncrypt)
        core.preferFails = true
        vm.setPreferEncrypt(false)
        assertEquals(true, vm.state.value.preferEncrypt)
    }

    @Test
    fun quickTapsSaveTheLastValueWhicheverCallWouldFinishFirst() {
        // Each core call waits on its own gate; the second is let go first.
        val first = CompletableDeferred<Unit>()
        val second = CompletableDeferred<Unit>()
        core.preferGates += listOf(first, second)
        val vm = viewModel()
        vm.setPreferEncrypt(true)
        vm.setPreferEncrypt(false)
        second.complete(Unit)
        first.complete(Unit)
        assertEquals(false, vm.state.value.preferEncrypt)
        assertEquals(false, core.prefer[1])
    }

    @Test
    fun anUnreadablePreferenceHidesOnlyItsRow() {
        core.preferFails = true
        val state = viewModel().state.value
        assertNull(state.preferEncrypt)
        assertEquals(false, state.screenLock)
    }

    @Test
    fun theScreenLockChangesOnlyAfterTheUnlock() {
        core.authFirst += "screenLock"
        val vm = viewModel()
        vm.setScreenLock(true)
        assertNotNull(vm.state.value.auth)
        assertEquals(false, vm.state.value.screenLock)
        assertTrue(vm.state.value.screenLockBusy)
        vm.authDone(true)
        assertEquals(listOf(true, true), core.screenLockCalls)
        assertEquals(true, vm.state.value.screenLock)
        assertFalse(vm.state.value.screenLockBusy)
        assertEquals(true, core.screenLock[1])
    }

    @Test
    fun aCancelledUnlockLeavesTheSettingUnchanged() {
        core.authFirst += "screenLock"
        val vm = viewModel()
        vm.setScreenLock(true)
        vm.authDone(false)
        assertEquals(listOf(true), core.screenLockCalls)
        assertEquals(false, vm.state.value.screenLock)
        assertFalse(vm.state.value.screenLockBusy)
        assertFalse(vm.state.value.screenLockFailed)
        assertNull(core.screenLock[1])
    }

    @Test
    fun aFailedChangeSaysSoAndLeavesTheSetting() {
        core.screenLockFailure = PgpFailure.Platform()
        val vm = viewModel()
        vm.setScreenLock(true)
        assertEquals(false, vm.state.value.screenLock)
        assertTrue(vm.state.value.screenLockFailed)
    }

    @Test
    fun noUnlockToAskForSaysSo() {
        core.authFirst += "screenLock"
        val vm = viewModel()
        vm.setScreenLock(true)
        vm.authUnavailable()
        assertEquals(false, vm.state.value.screenLock)
        assertTrue(vm.state.value.screenLockFailed)
        assertNull(vm.state.value.auth)
    }
}
