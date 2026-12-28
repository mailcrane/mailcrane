package app.mailcrane.ui.message

import android.app.Application
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertHasNoClickAction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.text.AnnotatedString
import app.mailcrane.core.LinkCheck
import app.mailcrane.core.LinkWarning
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * #3127: a link too long to hand to another app shows cut, with its warning and no Open or Copy; a link under the cap
 * keeps both, and a Copy the clipboard refused says so instead of crashing. The expected texts are this test's own.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class LinkPreviewDialogTest {
    @get:Rule
    val compose = createComposeRule()

    private val long = "https://example.org/" + "a".repeat(600_000)

    private fun show(
        url: String,
        warnings: List<LinkWarning> = emptyList(),
        onOpen: () -> Unit = {},
        onCopyFailed: () -> Unit = {},
        copy: (android.content.Context, String) -> Boolean = { _, _ -> true },
    ) = compose.setContent {
        MailcraneTheme {
            LinkPreviewDialog(
                preview = LinkPreview(url, LinkCheck("example.org", "example.org", false, warnings)),
                onOpen = onOpen,
                onDismiss = {},
                onCopyFailed = onCopyFailed,
                copy = copy,
            )
        }
    }

    /** Every text the dialog lays out. */
    private fun texts(): List<String> =
        compose
            .onAllNodesWithText("", substring = true)
            .fetchSemanticsNodes()
            .flatMap { node -> textsOf(node.config.getOrNull(SemanticsProperties.Text)) }

    private fun textsOf(texts: List<AnnotatedString>?): List<String> = texts.orEmpty().map { it.text }

    @Test
    fun aLinkOverTheCapHasNoOpenOrCopyAndSaysWhy() {
        show(long, warnings = listOf(LinkWarning.TooLong))
        compose.onAllNodesWithText("Open").assertCountEquals(0)
        compose.onAllNodesWithText("Copy link").assertCountEquals(0)
        compose.onNodeWithText("This link is too long to open safely.").assertIsDisplayed()
        // The app's warning stands in for the core's milder one.
        compose.onAllNodesWithText("This link is very long. Only the site is shown.").assertCountEquals(0)
        compose.onNodeWithText("Cancel").assertIsDisplayed()
        val longest = texts().maxOf { it.length }
        assertTrue("the longest text shown is $longest characters", longest <= 2_001)
        assertTrue(texts().any { it.startsWith("https://example.org/aaa") && it.endsWith("…") })
    }

    @Test
    fun aLinkOverTheCapKeepsItsOtherWarnings() {
        show("https://192.0.2.1/" + "a".repeat(600_000), warnings = listOf(LinkWarning.IpAddress))
        compose.onNodeWithText("This link is too long to open safely.").assertIsDisplayed()
        compose.onNodeWithText("The address is a number, not a name.").assertIsDisplayed()
        compose.onAllNodesWithText("Open").assertCountEquals(0)
        compose.onAllNodesWithText("Copy link").assertCountEquals(0)
    }

    @Test
    fun aLinkUnderTheCapKeepsOpenAndCopy() {
        var opened = 0
        show("https://example.org/a", onOpen = { opened++ })
        compose.onNodeWithText("Copy link").assertIsDisplayed()
        compose.onNodeWithText("Open").performClick()
        assertEquals(1, opened)
        compose.onAllNodesWithText("This link is too long to open safely.").assertCountEquals(0)
    }

    @Test
    fun aCopyTheClipboardRefusedSaysSo() {
        var failed = 0
        show("https://example.org/a", onCopyFailed = { failed++ }, copy = { _, _ -> false })
        compose.onNodeWithText("Copy link").performClick()
        assertEquals(1, failed)
    }

    @Test
    fun theUrlIsShownWithoutBidiControlsAndCopiedAsItOpens() {
        // #1964: an override in the URL can't reorder what the dialog shows; Copy gives the URL Open goes to.
        var copied: String? = null
        show(
            "https://evil.example/\u202Emoc.lapyap.www//:sptth",
            copy = { _, text ->
                copied = text
                true
            },
        )
        assertTrue(texts().contains("https://evil.example/moc.lapyap.www//:sptth"))
        assertTrue(texts().none { '\u202E' in it })
        compose.onNodeWithText("Copy link").performClick()
        assertEquals("https://evil.example/\u202Emoc.lapyap.www//:sptth", copied)
    }

    private val hidden = "This link holds hidden characters."

    @Test
    fun aLinkWithAHiddenCharacterSaysSo() {
        // #3159: "/log\u200Bin" shows as "/login", so the dialog says what it dropped. A hint: Open stays.
        show("https://example.org/log\u200Bin")
        assertTrue(texts().contains("https://example.org/login"))
        compose.onNodeWithText(hidden).assertIsDisplayed()
        compose.onNodeWithText("Open").assertIsDisplayed()
        // Text TalkBack reads, not a button the URL is wrapped in.
        compose.onNodeWithText(hidden).assertHasNoClickAction()
        compose.onNodeWithText("https://example.org/login").assertHasNoClickAction()
    }

    @Test
    fun aTagCharacterInTheLinkIsHiddenToo() {
        show("https://example.org/a" + String(Character.toChars(0xE0041)) + "b")
        assertTrue(texts().contains("https://example.org/ab"))
        compose.onNodeWithText(hidden).assertIsDisplayed()
    }

    @Test
    fun aLinkWithNoHiddenCharacterHasNoSuchLine() {
        show("https://example.org/login")
        compose.onAllNodesWithText(hidden).assertCountEquals(0)
    }

    @Test
    fun aZeroWidthJoinerOrNonJoinerIsNotHidden() {
        // Ordinary parts of Persian words and emoji (#1964 review).
        val persian = "https://fa.wikipedia.org/wiki/\u0645\u06CC\u200C\u062E\u0648\u0627\u0647\u0645"
        show("$persian/\uD83D\uDC69\u200D\uD83D\uDCBB")
        compose.onAllNodesWithText(hidden).assertCountEquals(0)
    }

    @Test
    fun aLinkOverTheCapWithAHiddenCharacterShowsBothWarnings() {
        show("https://example.org/\u2060" + "a".repeat(600_000), warnings = listOf(LinkWarning.TooLong))
        compose.onNodeWithText("This link is too long to open safely.").assertIsDisplayed()
        compose.onNodeWithText(hidden).assertIsDisplayed()
    }
}
