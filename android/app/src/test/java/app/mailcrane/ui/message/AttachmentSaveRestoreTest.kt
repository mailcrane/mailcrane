package app.mailcrane.ui.message

import android.app.Application
import android.net.Uri
import androidx.activity.compose.LocalActivityResultRegistryOwner
import androidx.activity.result.ActivityResultRegistry
import androidx.activity.result.ActivityResultRegistryOwner
import androidx.activity.result.contract.ActivityResultContract
import androidx.compose.material3.SnackbarHostState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.core.app.ActivityOptionsCompat
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.core.AttachmentInfo
import kotlinx.coroutines.awaitCancellation
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.io.File
import kotlin.io.path.createTempDirectory

/**
 * #1871: the save-as picker's result still writes the attachment after the activity is recreated while the
 * picker is open. The registry stands in for the activity's, which outlives a recreate the same way.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class AttachmentSaveRestoreTest {
    @get:Rule
    val compose = createComposeRule()

    private val app = ApplicationProvider.getApplicationContext<Application>()
    private val target: Uri = Uri.parse("content://downloads/picked")
    private val dir = createTempDirectory("save-as").toFile()

    /** Each part's file holds bytes named after it, so the copy shows which part was written. */
    private fun bytesOf(partId: String) = "part $partId bytes".toByteArray()

    private val written = mutableListOf<Pair<ByteArray, Uri>>()
    private val asked = mutableListOf<String>()

    private val registry = Registry()

    private class Registry : ActivityResultRegistry() {
        val launches = mutableListOf<Int>()

        override fun <I, O> onLaunch(
            requestCode: Int,
            contract: ActivityResultContract<I, O>,
            input: I,
            options: ActivityOptionsCompat?,
        ) {
            launches += requestCode
        }
    }

    private val owner =
        object : ActivityResultRegistryOwner {
            override val activityResultRegistry: ActivityResultRegistry get() = registry
        }

    private val snackbar = SnackbarHostState()
    private val saves = mutableListOf<(String, AttachmentInfo) -> Unit>()

    @After
    fun cleanUp() {
        dir.deleteRecursively()
    }

    /** While set, writing a part's file never ends, as a slow core write cut short by a recreate. */
    private var stuck = false

    @Composable
    private fun Card(gone: Set<String> = emptySet()) {
        val save =
            rememberSaveAs(
                file = { partId ->
                    asked += partId
                    if (stuck) awaitCancellation()
                    if (partId in gone) null else File(dir, partId).apply { writeBytes(bytesOf(partId)) }
                },
                copy = { file, uri ->
                    written += file.readBytes() to uri
                    true
                },
                snackbar = snackbar,
                suggestedName = { it.name },
            )
        saves += save
    }

    private fun show(
        cards: Int = 1,
        gone: Set<String> = emptySet(),
    ): StateRestorationTester {
        val restorer = StateRestorationTester(compose)
        restorer.setContent {
            CompositionLocalProvider(LocalActivityResultRegistryOwner provides owner) {
                repeat(cards) { Card(gone) }
            }
        }
        return restorer
    }

    private fun attachment(partId: String) =
        AttachmentInfo(name = "agenda $partId.pdf", mimeType = "application/pdf", size = 10u, partId = partId)

    private fun pick(uri: Uri?) {
        compose.runOnIdle { registry.dispatchResult(registry.launches.last(), uri) }
        compose.waitForIdle()
    }

    private fun shown(): String? = snackbar.currentSnackbarData?.visuals?.message

    private fun awaitShown(): String {
        compose.waitUntil(5_000) { shown() != null }
        return compose.runOnIdle { shown()!! }
    }

    private fun restore(restorer: StateRestorationTester) {
        saves.clear()
        restorer.emulateSavedInstanceStateRestore()
        compose.waitForIdle()
    }

    @Test
    fun aRecreateWhileThePickerIsOpenStillWritesTheFile() {
        val restorer = show()
        compose.runOnIdle { saves.last()("2", attachment("2")) }
        restore(restorer)
        pick(target)
        assertEquals(app.getString(R.string.attachment_saved), awaitShown())
        assertEquals(listOf("2"), asked)
        assertEquals(1, written.size)
        assertArrayEquals(bytesOf("2"), written[0].first)
        assertEquals(target, written[0].second)
    }

    @Test
    fun withoutARecreateItStillWrites() {
        show()
        compose.runOnIdle { saves.last()("2", attachment("2")) }
        pick(target)
        assertEquals(app.getString(R.string.attachment_saved), awaitShown())
        assertArrayEquals(bytesOf("2"), written.single().first)
    }

    @Test
    fun aCancelledPickerAfterARecreateWritesNothing() {
        val restorer = show()
        compose.runOnIdle { saves.last()("2", attachment("2")) }
        restore(restorer)
        pick(null)
        compose.runOnIdle {
            assertEquals(emptyList<String>(), asked)
            assertEquals(0, written.size)
            assertNull(shown())
        }
    }

    @Test
    fun aSecondResultWithNoNewLaunchWritesNothing() {
        val restorer = show()
        compose.runOnIdle { saves.last()("2", attachment("2")) }
        restore(restorer)
        pick(target)
        awaitShown()
        compose.runOnIdle { snackbar.currentSnackbarData?.dismiss() }
        pick(target)
        compose.runOnIdle { assertEquals(1, written.size) }
    }

    @Test
    fun aRecreateDuringTheWriteStartsItAgain() {
        val restorer = show()
        compose.runOnIdle {
            stuck = true
            saves.last()("2", attachment("2"))
        }
        pick(target)
        compose.runOnIdle {
            assertEquals(listOf("2"), asked)
            assertEquals(0, written.size)
            stuck = false
        }
        restore(restorer)
        assertEquals(app.getString(R.string.attachment_saved), awaitShown())
        assertEquals(listOf("2", "2"), asked)
        assertArrayEquals(bytesOf("2"), written.single().first)
        assertEquals(target, written.single().second)
    }

    @Test
    fun theLaterOfTwoSavesIsTheOneWritten() {
        val restorer = show()
        compose.runOnIdle {
            saves.last()("2", attachment("2"))
            saves.last()("3", attachment("3"))
        }
        restore(restorer)
        pick(target)
        awaitShown()
        assertArrayEquals(bytesOf("3"), written.single().first)
    }

    @Test
    fun withTwoCardsASaveOnTheSecondWritesTheSecondsPart() {
        val restorer = show(cards = 2)
        compose.runOnIdle {
            assertEquals(2, saves.size)
            saves[1]("B", attachment("B"))
        }
        restore(restorer)
        pick(target)
        assertEquals(app.getString(R.string.attachment_saved), awaitShown())
        assertEquals(listOf("B"), asked)
        assertArrayEquals(bytesOf("B"), written.single().first)
    }

    @Test
    fun aPartGoneAfterTheRestoreSaysItCantSave() {
        val restorer = show(gone = setOf("2"))
        compose.runOnIdle { saves.last()("2", attachment("2")) }
        restore(restorer)
        pick(target)
        assertEquals(app.getString(R.string.attachment_cant_save), awaitShown())
        assertEquals(0, written.size)
    }
}
