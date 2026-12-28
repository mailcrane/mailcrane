package app.mailcrane.ui.message

import android.app.Application
import android.net.Uri
import androidx.activity.compose.LocalActivityResultRegistryOwner
import androidx.activity.result.ActivityResultRegistry
import androidx.activity.result.ActivityResultRegistryOwner
import androidx.activity.result.contract.ActivityResultContract
import androidx.compose.foundation.layout.Box
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.core.app.ActivityOptionsCompat
import androidx.lifecycle.SavedStateHandle
import app.mailcrane.core.AttachmentInfo
import app.mailcrane.ui.MailLayout
import app.mailcrane.ui.MailPanes
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * #1871: the save-as picker's result still reaches the save it was launched for after the activity is recreated
 * while the picker is open; with a plain `remember` the attachment was forgotten and nothing was written. The
 * registry stands in for the activity's, and each picker's [SavedStateHandle] for its view model's, which both
 * outlive a recreate the same way. A rotation across the 600 dp switch composes the picker somewhere else (#1871
 * review), and a second Save as while one waits is ignored. What happens to the picked document next (the view
 * model's write, the screen lock, removing it on failure) is #2764's and is tested in MessageViewModelTest and
 * ConversationViewModelTest.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class AttachmentSaveRestoreTest {
    @get:Rule
    val compose = createComposeRule()

    private val target: Uri = Uri.parse("content://downloads/picked")

    /** What each picker handed over: the picker's index, the save and the document. */
    private val picked = mutableListOf<Triple<Int, PendingSave, Uri>>()

    /** The documents picked with no save waiting, to be removed. */
    private val unclaimed = mutableListOf<Uri>()

    /** Each picker's view model's saved state, which a recreate keeps. */
    private val handles = MutableList(2) { SavedStateHandle() }

    /** Each picker's view model's waiting save, which outlives a recreate and is shared by its compositions. */
    private val waiting = List(2) { WaitingSave(handles[it], "save-as-$it") }

    /** Where the picker is composed: the reader's place in one pane, or the detail pane beside the list. */
    private var layout = MailLayout.ONE_PANE

    private val registry = Registry()

    private class Registry : ActivityResultRegistry() {
        val launches = mutableListOf<Pair<Int, Any?>>()

        override fun <I, O> onLaunch(
            requestCode: Int,
            contract: ActivityResultContract<I, O>,
            input: I,
            options: ActivityOptionsCompat?,
        ) {
            launches += requestCode to input
        }
    }

    private val owner =
        object : ActivityResultRegistryOwner {
            override val activityResultRegistry: ActivityResultRegistry get() = registry
        }

    /** Each composed picker's launch, newest composition only. */
    private val saves = mutableListOf<(PendingSave) -> Unit>()

    @Composable
    private fun Picker(index: Int) {
        saves +=
            rememberSaveAs(
                waiting[index],
                onUnclaimed = { unclaimed += it },
                suggestedName = { it.name },
            ) { pending, uri ->
                picked += Triple(index, pending, uri)
            }
    }

    /** As MailboxScreen composes the reader: on its own in one pane, in `MailPanes`' detail pane otherwise. */
    @Composable
    private fun Mailbox(pickers: Int) {
        val detail: @Composable () -> Unit = { repeat(pickers) { Picker(it) } }
        if (layout == MailLayout.ONE_PANE) {
            Box { detail() }
        } else {
            MailPanes(layout, list = {}, detail = detail)
        }
    }

    private fun show(pickers: Int = 1): StateRestorationTester {
        val restorer = StateRestorationTester(compose)
        restorer.setContent {
            CompositionLocalProvider(LocalActivityResultRegistryOwner provides owner) { Mailbox(pickers) }
        }
        return restorer
    }

    private fun save(
        partId: String,
        messageId: Long = 4L,
    ) = PendingSave(
        messageId,
        AttachmentInfo(name = "agenda $partId.pdf", mimeType = "application/pdf", size = 10u, partId = partId),
    )

    private fun pick(uri: Uri?) {
        compose.runOnIdle { registry.dispatchResult(registry.launches.last().first, uri) }
        compose.waitForIdle()
    }

    private fun restore(restorer: StateRestorationTester) {
        saves.clear()
        restorer.emulateSavedInstanceStateRestore()
        compose.waitForIdle()
    }

    /** The issue's criterion: recreated between the launch and the result, the save still goes ahead. */
    @Test
    fun aRecreateWhileThePickerIsOpenStillHandsOverTheSave() {
        val restorer = show()
        compose.runOnIdle { saves.last()(save("pgp/1.2")) }
        restore(restorer)
        pick(target)
        compose.runOnIdle { assertEquals(listOf(Triple(0, save("pgp/1.2"), target)), picked) }
    }

    @Test
    fun withoutARecreateItStillHandsItOver() {
        show()
        compose.runOnIdle { saves.last()(save("2")) }
        compose.runOnIdle { assertEquals("agenda 2.pdf", registry.launches.single().second) }
        pick(target)
        compose.runOnIdle { assertEquals(listOf(Triple(0, save("2"), target)), picked) }
    }

    @Test
    fun aCancelledPickerAfterARecreateHandsNothingOver() {
        val restorer = show()
        compose.runOnIdle { saves.last()(save("2")) }
        restore(restorer)
        pick(null)
        compose.runOnIdle { assertEquals(emptyList<Any>(), picked) }
    }

    @Test
    fun aSecondResultWithNoNewLaunchHandsNothingOver() {
        val restorer = show()
        compose.runOnIdle { saves.last()(save("2")) }
        restore(restorer)
        pick(target)
        pick(target)
        compose.runOnIdle { assertEquals(1, picked.size) }
    }

    /** #1871 review: a phone rotated from portrait (one pane) to landscape (two panes) with the picker open. */
    @Test
    fun aRotationAcrossTheLayoutSwitchStillHandsOverTheSave() {
        val restorer = show()
        compose.runOnIdle { saves.last()(save("pgp/1.2")) }
        layout = MailLayout.TWO_PANES
        restore(restorer)
        pick(target)
        compose.runOnIdle {
            assertEquals(listOf(Triple(0, save("pgp/1.2"), target)), picked)
            assertEquals(emptyList<Uri>(), unclaimed)
        }
    }

    @Test
    fun aRotationBackToOnePaneStillHandsOverTheSave() {
        layout = MailLayout.TWO_PANES
        val restorer = show()
        compose.runOnIdle { saves.last()(save("2")) }
        layout = MailLayout.ONE_PANE
        restore(restorer)
        pick(target)
        compose.runOnIdle { assertEquals(listOf(Triple(0, save("2"), target)), picked) }
    }

    /** #1871 review: two cards' Save as tapped before the picker covers the screen; the first one stands. */
    @Test
    fun aSecondSaveWhileOneWaitsIsIgnored() {
        val restorer = show()
        compose.runOnIdle {
            saves.last()(save("2", messageId = 4L))
            saves.last()(save("3", messageId = 5L))
        }
        compose.runOnIdle { assertEquals(1, registry.launches.size) }
        restore(restorer)
        pick(target)
        compose.runOnIdle { assertEquals(listOf(save("2", messageId = 4L)), picked.map { it.second }) }
    }

    @Test
    fun onceAnsweredASaveCanWaitAgain() {
        show()
        compose.runOnIdle { saves.last()(save("2")) }
        pick(null)
        compose.runOnIdle { saves.last()(save("3")) }
        pick(target)
        compose.runOnIdle {
            assertEquals(2, registry.launches.size)
            assertEquals(listOf(save("3")), picked.map { it.second })
        }
    }

    /** A picked document whose save was lost is handed over to be removed, never left empty. */
    @Test
    fun aDocumentPickedWithNoSaveWaitingIsHandedOverForRemoval() {
        val restorer = show()
        compose.runOnIdle { saves.last()(save("2")) }
        handles[0].remove<Any>("save-as-0")
        restore(restorer)
        pick(target)
        compose.runOnIdle {
            assertEquals(emptyList<Any>(), picked)
            assertEquals(listOf(target), unclaimed)
        }
    }

    /** Self-review: one view model's picker composed twice for a moment; the one left still launches and saves. */
    @Test
    fun aPickerComposedTwiceStillWorksOnceOneLeaves() {
        var both by mutableStateOf(true)
        compose.setContent {
            CompositionLocalProvider(LocalActivityResultRegistryOwner provides owner) {
                if (both) Picker(0)
                Picker(0)
            }
        }
        val remaining = compose.runOnIdle { saves[1] }
        compose.runOnIdle { both = false }
        compose.runOnIdle { remaining(save("2")) }
        pick(target)
        compose.runOnIdle { assertEquals(listOf(Triple(0, save("2"), target)), picked) }
    }

    @Test
    fun withTwoPickersTheSecondsSaveGoesToTheSecond() {
        val restorer = show(pickers = 2)
        compose.runOnIdle {
            assertEquals(2, saves.size)
            saves[1](save("B", messageId = 7L))
        }
        restore(restorer)
        pick(target)
        compose.runOnIdle { assertEquals(listOf(Triple(1, save("B", messageId = 7L), target)), picked) }
    }

    @Test
    fun aPendingSaveSurvivesItsSavedState() {
        val pending = save("pgp/1.2", messageId = Long.MAX_VALUE)
        assertEquals(pending, pendingSaveOf(savedPendingSave(pending)))
        val waiting = WaitingSave(SavedStateHandle(), "k")
        waiting.pending = pending
        assertEquals(pending, waiting.pending)
        waiting.pending = null
        assertNull(waiting.pending)
        assertNull(pendingSaveOf(listOf("not", "a", "save")))
        assertNull(pendingSaveOf("2"))
    }
}
