package app.mailcrane.ui.message

import android.app.Application
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction
import app.mailcrane.core.AttachmentInfo
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * #1437: each attachment's Save button says which file it saves ("Save agenda.pdf"), so a message with several
 * attachments doesn't give several identical "Save" buttons. The row's own tap says it opens the file.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en")
class AttachmentSaveLabelTest {
    @get:Rule
    val compose = createComposeRule()

    private val agenda = AttachmentInfo(name = "agenda.pdf", mimeType = "application/pdf", size = 2048u, partId = "2")
    private val minutes =
        AttachmentInfo(
            name = "minutes.docx",
            mimeType = "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            size = 4096u,
            partId = "3",
        )

    private val saved = mutableListOf<AttachmentInfo>()
    private val opened = mutableListOf<AttachmentInfo>()

    private fun show(vararg attachments: AttachmentInfo) {
        compose.setContent {
            MailcraneTheme {
                Attachments(attachments.toList(), onOpen = { opened += it }, onSave = { saved += it })
            }
        }
    }

    /** A node whose spoken name (its content description) is exactly [name]. */
    private fun named(name: String) = hasContentDescription(name, substring = false)

    @Test
    fun eachSaveButtonNamesItsOwnFile() {
        show(agenda, minutes)
        compose.onAllNodes(named("Save agenda.pdf")).assertCountEquals(1)
        compose.onAllNodes(named("Save minutes.docx")).assertCountEquals(1)
        // No button is named only "Save" any more.
        compose.onAllNodes(named("Save")).assertCountEquals(0)
    }

    @Test
    fun theNamedButtonSavesItsFileAndOpensNothing() {
        show(agenda, minutes)
        compose.onNode(named("Save minutes.docx")).performClick()
        assertEquals(listOf(minutes), saved)
        assertEquals(emptyList<AttachmentInfo>(), opened)
    }

    @Test
    fun anUnnamedFileIsSavedAsTheRowNamesIt() {
        show(agenda.copy(name = ""))
        compose.onAllNodes(named("Save Unnamed file")).assertCountEquals(1)
        compose.onAllNodes(named("Save ")).assertCountEquals(0)
    }

    @Test
    fun theButtonIsStillOneButtonThatShowsSave() {
        show(agenda)
        val node = compose.onNode(named("Save agenda.pdf")).fetchSemanticsNode()
        assertEquals(Role.Button, node.config.getOrNull(SemanticsProperties.Role))
        assertEquals(listOf("Save"), node.config.getOrNull(SemanticsProperties.Text)?.map { it.text })
        // One click action, and no other action that would make TalkBack offer a second one.
        assertEquals(true, node.config.contains(SemanticsActions.OnClick))
        assertEquals(false, node.config.contains(SemanticsActions.OnLongClick))
    }

    @Test
    fun theRowsTapSaysItOpensTheFile() {
        show(agenda, minutes)
        // The row: it shows the file's name and has its own click, apart from the Save button.
        val row = compose.onNode(hasText("agenda.pdf") and hasClickAction())
        assertEquals(
            "Open",
            row
                .fetchSemanticsNode()
                .config
                .getOrNull(SemanticsActions.OnClick)
                ?.label,
        )
        row.performSemanticsAction(SemanticsActions.OnClick)
        assertEquals(listOf(agenda), opened)
        assertEquals(emptyList<AttachmentInfo>(), saved)
    }

    @Test
    fun aLongNameIsCappedKeepingItsStartAndExtension() {
        val long = "résumé-" + "x".repeat(300) + ".pdf"
        show(agenda.copy(name = long), minutes.copy(name = "ملف.pdf"))
        val spoken = "résumé-" + "x".repeat(SPOKEN_FILE_NAME_MAX - 1 - "résumé-".length - ".pdf".length) + "….pdf"
        assertEquals(SPOKEN_FILE_NAME_MAX, spoken.length)
        compose.onAllNodes(named("Save $spoken")).assertCountEquals(1)
        // The row reads the same capped name, not the whole one it shows.
        compose.onAllNodes(hasContentDescription(spoken, substring = false)).assertCountEquals(1)
        compose.onAllNodes(hasContentDescription(long, substring = true)).assertCountEquals(0)
        // A short right-to-left name is read whole.
        compose.onAllNodes(named("Save ملف.pdf")).assertCountEquals(1)
    }

    @Test
    fun aNameWithLineBreaksIsOneLine() {
        show(agenda.copy(name = "agenda\r\nfinal\t.pdf"))
        compose.onAllNodes(named("Save agenda final .pdf")).assertCountEquals(1)
        compose.onAllNodes(hasText("agenda final .pdf")).assertCountEquals(1)
    }

    @Test
    fun bidiControlsCantReorderAName() {
        show(agenda.copy(name = "invoice\u202Etxt.exe"))
        compose.onAllNodes(hasText("invoicetxt.exe")).assertCountEquals(1)
        compose.onAllNodes(named("Save invoicetxt.exe")).assertCountEquals(1)
    }

    private fun spoken(name: String) = spokenFileName(name) { start, extension -> "$start|$extension" }

    @Test
    fun capping() {
        // Up to the cap, the name is whole.
        val atCap = "a".repeat(SPOKEN_FILE_NAME_MAX - 4) + ".txt"
        assertEquals(atCap, spoken(atCap))
        // No extension, one too long to be one, or one with a space: just the start.
        assertEquals("b".repeat(SPOKEN_FILE_NAME_MAX - 1) + "|", spoken("b".repeat(100)))
        assertEquals("c".repeat(SPOKEN_FILE_NAME_MAX - 1) + "|", spoken("c".repeat(80) + "." + "d".repeat(20)))
        assertEquals("e".repeat(SPOKEN_FILE_NAME_MAX - 1) + "|", spoken("e".repeat(80) + "Dr. Smith"))
        // A surrogate pair at the cut is kept whole, never split.
        val clip = "\uD83D\uDCCE"
        assertEquals(clip.repeat(SPOKEN_FILE_NAME_MAX - 5) + "|.pdf", spoken(clip.repeat(70) + ".pdf"))
        // So is a letter with its combining accent: the cut falls before the "e", not between it and its accent.
        assertEquals("e\u0301".repeat(27) + "|.pdf", spoken("e\u0301".repeat(40) + ".pdf"))
    }
}
