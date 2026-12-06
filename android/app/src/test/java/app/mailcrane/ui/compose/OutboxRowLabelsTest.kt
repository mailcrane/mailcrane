package app.mailcrane.ui.compose

import android.app.Application
import androidx.compose.foundation.layout.Column
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.performClick
import app.mailcrane.core.OutboxEntry
import app.mailcrane.core.OutboxEntryState
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * #1440: each Outbox row's Retry, Send now, Edit and Delete buttons say which message they act on, so TalkBack
 * tells one row's Delete from another's. The expected names are written out here from the English strings, with
 * the subject and the recipients each between FIRST STRONG ISOLATE and POP DIRECTIONAL ISOLATE (#1449).
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which this test doesn't need.
@Config(sdk = [35], application = Application::class)
class OutboxRowLabelsTest {
    @get:Rule
    val compose = createComposeRule()

    private fun entry(
        id: Long,
        to: String,
        subject: String,
        state: OutboxEntryState = OutboxEntryState.FAILED,
        canSendNow: Boolean = false,
    ) = OutboxEntry(id, to, subject, state, null, 0u, 0, null, null, canSendNow)

    private val tapped = mutableListOf<String>()

    /** [text] between FSI and PDI, written out here rather than taken from the code under test. */
    private fun fsi(text: String) = "\u2068$text\u2069"

    private fun show(vararg entries: OutboxEntry) {
        compose.setContent {
            MailcraneTheme {
                Column {
                    entries.forEach { e ->
                        OutboxRow(
                            entry = e,
                            beingSent = false,
                            onRetry = { tapped += "retry $it" },
                            onSendNow = { tapped += "sendNow $it" },
                            onEdit = { tapped += "edit $it" },
                            onDelete = { tapped += "delete $it" },
                        )
                    }
                }
            }
        }
    }

    private val isButton =
        SemanticsMatcher("is a button with one click") {
            it.config.getOrNull(SemanticsProperties.Role) == Role.Button &&
                it.config.getOrNull(SemanticsActions.OnClick) != null
        }

    private fun one(name: String) =
        compose.onAllNodesWithContentDescription(name).assertCountEquals(1)[0].assert(isButton)

    private fun none(name: String) = compose.onAllNodesWithContentDescription(name).assertCountEquals(0)

    private val lunch = entry(1, "bob@example.org", "Lunch plans")
    private val invoice = entry(2, "carol@example.net", "Invoice")

    @Test
    fun eachButtonNamesItsOwnMessage() {
        show(lunch, invoice)
        for (action in listOf("Retry", "Edit", "Delete")) {
            one("$action ${fsi("Lunch plans")} to ${fsi("bob@example.org")}")
            one("$action ${fsi("Invoice")} to ${fsi("carol@example.net")}")
        }
        // No node's whole name is the bare label, and every visible label sits on a node that names its message.
        for (bare in listOf("Retry", "Edit", "Delete", "Send now")) {
            none(bare)
            compose.onAllNodes(hasText(bare)).fetchSemanticsNodes().forEach { node ->
                val names = node.config.getOrNull(SemanticsProperties.ContentDescription).orEmpty()
                assertTrue("$bare node is named $names", names.single().startsWith("$bare "))
            }
        }
        // The visible texts stay as they were.
        compose.onAllNodes(hasText("Delete")).assertCountEquals(2)
        compose.onAllNodes(hasText("Retry")).assertCountEquals(2)
        compose.onAllNodes(hasText("Edit")).assertCountEquals(2)
    }

    @Test
    fun sendNowNamesItsMessage() {
        show(entry(3, "bob@example.org", "Lunch plans", OutboxEntryState.QUEUED, canSendNow = true))
        one("Send now ${fsi("Lunch plans")} to ${fsi("bob@example.org")}")
        none("Send now")
    }

    @Test
    fun eachButtonActsOnItsOwnMessage() {
        val queued = entry(4, "carol@example.net", "Invoice", OutboxEntryState.QUEUED, canSendNow = true)
        show(lunch, queued)
        one("Delete ${fsi("Invoice")} to ${fsi("carol@example.net")}").performClick()
        assertEquals(listOf("delete 4"), tapped)
        tapped.clear()
        one("Edit ${fsi("Invoice")} to ${fsi("carol@example.net")}").performClick()
        assertEquals(listOf("edit 4"), tapped)
        tapped.clear()
        one("Send now ${fsi("Invoice")} to ${fsi("carol@example.net")}").performClick()
        assertEquals(listOf("sendNow 4"), tapped)
        tapped.clear()
        one("Retry ${fsi("Lunch plans")} to ${fsi("bob@example.org")}").performClick()
        assertEquals(listOf("retry 1"), tapped)
    }

    @Test
    fun aBlankSubjectOrRecipientLeavesNoGap() {
        show(
            entry(5, "bob@example.org", " "),
            entry(6, "", "Lunch plans"),
            entry(7, "", ""),
        )
        one("Delete ${fsi("(no subject)")} to ${fsi("bob@example.org")}")
        one("Delete ${fsi("Lunch plans")}")
        one("Delete ${fsi("(no subject)")}")
        compose.onAllNodes(hasContentDescription(" to ", substring = true)).fetchSemanticsNodes().forEach {
            val name = it.config[SemanticsProperties.ContentDescription].single()
            assertTrue(name, name.endsWith(" to ${fsi("bob@example.org")}"))
        }
    }

    @Test
    fun aSubjectOrRecipientOfOnlyInvisibleCharactersCountsAsBlank() {
        show(
            entry(11, "\u202E", "Lunch plans"),
            entry(12, "carol@example.net", "\u2067\u200F "),
            entry(13, "\u200B\uFEFF", "Invoice"),
            entry(14, "dave@example.com", "\u200B\u00AD"),
        )
        one("Delete ${fsi("Lunch plans")}")
        one("Delete ${fsi("(no subject)")} to ${fsi("carol@example.net")}")
        one("Delete ${fsi("Invoice")}")
        one("Delete ${fsi("(no subject)")} to ${fsi("dave@example.com")}")
        compose.onAllNodes(hasContentDescription(" to ", substring = true)).fetchSemanticsNodes().forEach {
            val name = it.config[SemanticsProperties.ContentDescription].single()
            assertTrue(name, name.endsWith("example.net\u2069") || name.endsWith("example.com\u2069"))
        }
    }

    @Test
    fun manyRecipientsAndOtherScriptsPassThroughWhole() {
        val to = (1..30).joinToString(", ") { "person$it@example.org" }
        show(entry(8, to, "résumé"), entry(9, "carol@example.net", "تقرير"))
        one("Delete ${fsi("résumé")} to ${fsi(to)}")
        one("Delete ${fsi("تقرير")} to ${fsi("carol@example.net")}")
    }

    @Test
    fun aMessageNotSavedHasRetryAndDeleteButNoEdit() {
        show(entry(10, "bob@example.org", "Lunch plans", OutboxEntryState.NOT_SAVED))
        one("Retry ${fsi("Lunch plans")} to ${fsi("bob@example.org")}")
        one("Delete ${fsi("Lunch plans")} to ${fsi("bob@example.org")}")
        none("Edit ${fsi("Lunch plans")} to ${fsi("bob@example.org")}")
    }
}
