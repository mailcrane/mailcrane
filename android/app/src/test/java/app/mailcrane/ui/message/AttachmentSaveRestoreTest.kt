package app.mailcrane.ui.message

import android.app.Application
import android.net.Uri
import androidx.activity.compose.LocalActivityResultRegistryOwner
import androidx.activity.result.ActivityResultRegistry
import androidx.activity.result.ActivityResultRegistryOwner
import androidx.activity.result.contract.ActivityResultContract
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.saveable.SaverScope
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.core.app.ActivityOptionsCompat
import app.mailcrane.core.AttachmentInfo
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
 * registry stands in for the activity's, which outlives a recreate the same way. What happens to the picked
 * document next (the view model's write, the screen lock, removing it on failure) is #2764's and is tested in
 * MessageViewModelTest and ConversationViewModelTest.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class AttachmentSaveRestoreTest {
    @get:Rule
    val compose = createComposeRule()

    private val target: Uri = Uri.parse("content://downloads/picked")

    /** What each picker handed over: the picker's index, the save and the document. */
    private val picked = mutableListOf<Triple<Int, PendingSave, Uri>>()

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
        saves += rememberSaveAs(suggestedName = { it.name }) { pending, uri -> picked += Triple(index, pending, uri) }
    }

    private fun show(pickers: Int = 1): StateRestorationTester {
        val restorer = StateRestorationTester(compose)
        restorer.setContent {
            CompositionLocalProvider(LocalActivityResultRegistryOwner provides owner) {
                repeat(pickers) { Picker(it) }
            }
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

    @Test
    fun theLaterOfTwoSavesIsTheOneHandedOver() {
        val restorer = show()
        compose.runOnIdle {
            saves.last()(save("2"))
            saves.last()(save("3"))
        }
        restore(restorer)
        pick(target)
        compose.runOnIdle { assertEquals(listOf(save("3")), picked.map { it.second }) }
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
    fun aPendingSaveSurvivesItsSaver() {
        val scope = SaverScope { true }
        val pending = save("pgp/1.2", messageId = Long.MAX_VALUE)
        val saved = with(PendingSaveSaver) { scope.save(pending) }
        assertEquals(pending, PendingSaveSaver.restore(saved!!))
        assertNull(PendingSaveSaver.restore(listOf("not", "a", "save")))
        assertNull(PendingSaveSaver.restore("2"))
    }
}
