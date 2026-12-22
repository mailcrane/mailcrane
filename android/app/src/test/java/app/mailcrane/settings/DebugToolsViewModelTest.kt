package app.mailcrane.settings

import app.mailcrane.debug.DebugTools
import app.mailcrane.debug.NoDebugTools
import app.mailcrane.security.CryptoUi
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

private class FakeDebugTools(
    private val forgot: suspend () -> Int = { 0 },
    private val keys: suspend () -> Int = { 0 },
    private val result: suspend () -> Int,
) : DebugTools {
    var calls = 0
    var forgets = 0
    var keyLoads = 0

    override val available: Boolean = true

    override suspend fun loadFixtures(): Int {
        calls++
        return result()
    }

    override suspend fun forgetBodies(): Int {
        forgets++
        return forgot()
    }

    override suspend fun loadPgpKeys(): Int {
        keyLoads++
        return keys()
    }
}

@OptIn(ExperimentalCoroutinesApi::class)
class DebugToolsViewModelTest {
    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    /** Runs [body] with the crypto screens on (#1666), as a crypto test build has them. */
    private fun withCryptoUi(body: suspend kotlinx.coroutines.test.TestScope.() -> Unit) =
        runTest {
            val was = CryptoUi.enabled
            CryptoUi.enabled = true
            try {
                body()
            } finally {
                CryptoUi.enabled = was
            }
        }

    @Test
    fun releaseBuildsHaveNothingToShowOrRun() {
        val vm = DebugToolsViewModel(NoDebugTools)
        assertFalse(vm.available)
        var refreshed = false
        vm.loadFixtures { refreshed = true }
        assertEquals(TestMailState.Idle, vm.state.value)
        assertFalse(refreshed)
    }

    @Test
    fun loadingReportsTheCountAndRefreshesTheAccounts() =
        runTest {
            val gate = CompletableDeferred<Int>()
            val tools = FakeDebugTools { gate.await() }
            val vm = DebugToolsViewModel(tools)
            var refreshed = 0
            vm.loadFixtures { refreshed++ }
            assertEquals(TestMailState.Loading, vm.state.value)
            // A second tap while loading does nothing.
            vm.loadFixtures { refreshed++ }
            gate.complete(96)
            assertEquals(TestMailState.Loaded(96), vm.state.value)
            assertEquals(1, tools.calls)
            assertEquals(1, refreshed)
        }

    /** #1054: release builds can't reach it; the tool does nothing there. */
    @Test
    fun releaseBuildsCantForgetBodies() =
        runTest {
            val vm = DebugToolsViewModel(NoDebugTools)
            vm.askToForgetBodies()
            assertEquals(ForgetBodiesState.Idle, vm.forget.value)
            vm.forgetBodies()
            assertEquals(ForgetBodiesState.Idle, vm.forget.value)
            assertEquals(0, NoDebugTools.forgetBodies())
        }

    /** #1054: it asks first; cancelling forgets nothing, confirming reports the count. */
    @Test
    fun forgettingBodiesAsksFirstThenReportsTheCount() =
        runTest {
            val tools = FakeDebugTools(forgot = { 12 }, result = { 0 })
            val vm = DebugToolsViewModel(tools)
            vm.forgetBodies()
            assertEquals("never without the dialog", 0, tools.forgets)
            vm.askToForgetBodies()
            assertEquals(ForgetBodiesState.Confirming, vm.forget.value)
            vm.cancelForgetBodies()
            assertEquals(ForgetBodiesState.Idle, vm.forget.value)
            assertEquals(0, tools.forgets)
            vm.askToForgetBodies()
            vm.forgetBodies()
            assertEquals(ForgetBodiesState.Done(12), vm.forget.value)
            assertEquals(1, tools.forgets)
        }

    @Test
    fun aFailedForgetIsShown() =
        runTest {
            val vm = DebugToolsViewModel(FakeDebugTools(forgot = { throw IllegalStateException("db") }, result = { 0 }))
            vm.askToForgetBodies()
            vm.forgetBodies()
            assertEquals(ForgetBodiesState.Failed, vm.forget.value)
        }

    /** #1666: release builds show and load no test keys. */
    @Test
    fun releaseBuildsLoadNoTestKeys() =
        runTest {
            val vm = DebugToolsViewModel(NoDebugTools)
            vm.loadPgpKeys()
            assertEquals(TestKeysState.Idle, vm.keys.value)
            assertEquals(0, NoDebugTools.loadPgpKeys())
        }

    /** #1666 review: with the crypto screens off the row isn't offered and nothing loads. */
    @Test
    fun noTestKeysWithTheCryptoScreensOff() =
        runTest {
            val was = CryptoUi.enabled
            CryptoUi.enabled = false
            try {
                val tools = FakeDebugTools(keys = { 2 }, result = { 0 })
                val vm = DebugToolsViewModel(tools)
                assertFalse(vm.pgpKeysAvailable)
                vm.loadPgpKeys()
                assertEquals(TestKeysState.Idle, vm.keys.value)
                assertEquals(0, tools.keyLoads)
            } finally {
                CryptoUi.enabled = was
            }
        }

    /** #1666: loading reports how many keys, and a second tap while loading does nothing. */
    @Test
    fun loadingTestKeysReportsTheCount() =
        withCryptoUi {
            val gate = CompletableDeferred<Int>()
            val tools = FakeDebugTools(keys = { gate.await() }, result = { 0 })
            val vm = DebugToolsViewModel(tools)
            vm.loadPgpKeys()
            assertEquals(TestKeysState.Loading, vm.keys.value)
            vm.loadPgpKeys()
            gate.complete(2)
            assertEquals(TestKeysState.Loaded(2), vm.keys.value)
            assertEquals(1, tools.keyLoads)
            assertEquals("test mail untouched", 0, tools.calls)
        }

    /** #1666: a failure (a missing asset, a refused key wrap) is shown, and the row can be tapped again. */
    @Test
    fun aFailedKeyLoadIsShown() =
        withCryptoUi {
            val vm = DebugToolsViewModel(FakeDebugTools(keys = { throw IllegalStateException("wrap") }, result = { 0 }))
            vm.loadPgpKeys()
            assertEquals(TestKeysState.Failed, vm.keys.value)
        }

    @Test
    fun aFailureIsShownAndNothingRefreshes() =
        runTest {
            val vm = DebugToolsViewModel(FakeDebugTools { throw IllegalStateException("storage") })
            var refreshed = false
            vm.loadFixtures { refreshed = true }
            assertEquals(TestMailState.Failed, vm.state.value)
            assertFalse(refreshed)
            assertTrue(vm.available)
        }

    @Test
    fun holdComposeLoadsTurnsTheToolsHoldOnAndOff() {
        // #453: the switch reaches the tools, and shows what they say.
        class HoldTools : DebugTools {
            val flow = MutableStateFlow(0L)
            val hold get() = flow.value
            override val available = true

            override suspend fun loadFixtures() = 0

            override val composeLoadHold get() = flow

            override fun setComposeLoadHold(on: Boolean) {
                flow.value = if (on) 5_000L else 0L
            }
        }
        val tools = HoldTools()
        val vm = DebugToolsViewModel(tools)
        assertFalse(vm.holdComposeLoads.value)
        vm.setHoldComposeLoads(true)
        assertTrue(vm.holdComposeLoads.value)
        assertEquals(5_000L, tools.hold)
        vm.setHoldComposeLoads(false)
        assertFalse(vm.holdComposeLoads.value)
        // A second screen's view model sees the same hold, turned on elsewhere (#1144 review).
        val other = DebugToolsViewModel(tools)
        tools.setComposeLoadHold(true)
        assertTrue(other.holdComposeLoads.value)
        assertTrue(vm.holdComposeLoads.value)
        // Release builds: nothing to turn on.
        val none = DebugToolsViewModel(NoDebugTools)
        none.setHoldComposeLoads(true)
        assertFalse(none.holdComposeLoads.value)
    }
}
