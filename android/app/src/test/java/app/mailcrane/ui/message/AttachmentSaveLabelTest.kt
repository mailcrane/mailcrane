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
    fun aLongNonAsciiNameIsReadInFull() {
        val long = "résumé-" + "x".repeat(300) + ".pdf"
        show(agenda.copy(name = long), minutes.copy(name = "ملف.pdf"))
        compose.onAllNodes(named("Save $long")).assertCountEquals(1)
        compose.onAllNodes(named("Save ملف.pdf")).assertCountEquals(1)
    }
}
