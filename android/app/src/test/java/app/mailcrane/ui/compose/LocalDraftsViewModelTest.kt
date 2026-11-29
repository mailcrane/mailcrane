package app.mailcrane.ui.compose

import app.mailcrane.core.DraftFailure
import app.mailcrane.core.DraftSummary
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/** #792: a failed read of the local drafts is said, never shown as "no drafts". */
@OptIn(ExperimentalCoroutinesApi::class)
class LocalDraftsViewModelTest {
    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    private fun draft(id: Long) = DraftSummary(id, "bob@example.net", "Plans", "", 0, false, false)

    @Test
    fun aFailedReadKeepsTheDraftsAndSaysSo() {
        val core = ComposeViewModelTest.FakeCore().apply { draftSummaries = listOf(draft(1)) }
        val vm = LocalDraftsViewModel(core, 1)
        vm.refresh()
        assertEquals(listOf(draft(1)), vm.drafts.value)
        assertFalse(vm.loadFailed.value)
        core.draftsFailure = DraftFailure.Storage()
        vm.refresh()
        assertTrue("said", vm.loadFailed.value)
        assertEquals("the drafts read before stay", listOf(draft(1)), vm.drafts.value)
        core.draftsFailure = null
        vm.refresh()
        assertFalse(vm.loadFailed.value)
    }

    @Test
    fun aFailedFirstReadIsNotAnEmptyList() {
        val core = ComposeViewModelTest.FakeCore().apply { draftsFailure = DraftFailure.Storage() }
        val vm = LocalDraftsViewModel(core, 1)
        vm.refresh()
        assertTrue(vm.loadFailed.value)
        assertEquals("unknown, not \"no drafts\"", null, vm.drafts.value)
    }

    @Test
    fun anyOtherFailureIsSaidTooNeverACrash() {
        // #808 review: not only DraftFailure.
        val core = ComposeViewModelTest.FakeCore().apply { draftsError = IllegalStateException("binding") }
        val vm = LocalDraftsViewModel(core, 1)
        vm.refresh()
        assertTrue(vm.loadFailed.value)
    }

    @Test
    fun aSuccessfulEmptyReadIsTheRealEmptyState() {
        val vm = LocalDraftsViewModel(ComposeViewModelTest.FakeCore(), 1)
        vm.refresh()
        assertEquals(emptyList<DraftSummary>(), vm.drafts.value)
        assertFalse(vm.loadFailed.value)
    }
}
