package app.mailcrane.ui.messagelist

import android.app.Application
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.style.ResolvedTextDirection
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.settings.MailboxDensity
import app.mailcrane.ui.search.SearchChipActions
import app.mailcrane.ui.search.SearchContent
import app.mailcrane.ui.search.SearchState
import app.mailcrane.ui.theme.LocalMailboxDensity
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.time.LocalDateTime
import java.time.ZoneId
import java.time.ZonedDateTime
import java.util.Locale

/**
 * #1420: in All inboxes (and search across every account) a row names its account, by its address, in what
 * TalkBack reads and in what the row shows, so the account isn't told by the dot's colour alone.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class AccountLabelRowTest {
    @get:Rule
    val compose = createComposeRule()

    private val resources get() = ApplicationProvider.getApplicationContext<Application>().resources

    /** [address] between LEFT-TO-RIGHT ISOLATE and POP DIRECTIONAL ISOLATE, as a row shows it (#1728). */
    private fun lri(address: String) = "\u2066$address\u2069"

    /** [text] between FIRST STRONG ISOLATE and POP DIRECTIONAL ISOLATE, as a preview after an address (#1728). */
    private fun fsi(text: String) = "\u2068$text\u2069"

    private val zone = ZoneId.of("Europe/London")
    private val now = ZonedDateTime.of(LocalDateTime.of(2026, 11, 24, 15, 0), zone)

    // A Unified Inbox row: it carries its account's id, as list_unified_inbox gives it.
    private val devMail =
        MessageSummary(
            priority = Priority.NORMAL,
            id = 4,
            fromName = "Dev Mail",
            fromAddr = "dev@example.org",
            subject = "Dev Mail 2 · 4",
            snippet = "Shall we meet at noon?",
            date = ZonedDateTime.of(LocalDateTime.of(2026, 11, 24, 0, 58), zone).toEpochSecond(),
            isSeen = false,
            isFlagged = false,
            hasAttachments = false,
            accountId = 2,
            accountColor = 3u,
        )

    private fun description(accountLabel: String?) =
        rowDescription(devMail, "Dev Mail", "Dev Mail 2 · 4", "12:58 AM", resources, accountLabel = accountLabel)

    @Test
    fun theDescriptionNamesTheAccount() {
        assertEquals(
            "Unread. From Dev Mail. Subject: Dev Mail 2 · 4. 12:58 AM. Account test2@example.org.",
            description("test2@example.org"),
        )
    }

    @Test
    fun withoutAnAccountTheDescriptionIsAsBefore() {
        assertEquals("Unread. From Dev Mail. Subject: Dev Mail 2 · 4. 12:58 AM.", description(null))
    }

    @Test
    fun theAccountComesAfterTheAttachmentAndBeforeTheCount() {
        assertEquals(
            "Unread. From Dev Mail. Subject: Dev Mail 2 · 4. 12:58 AM. Has attachment. Account test2@example.org. " +
                "3 messages.",
            rowDescription(
                devMail.copy(hasAttachments = true),
                "Dev Mail",
                "Dev Mail 2 · 4",
                "12:58 AM",
                resources,
                countLabel = "3 messages",
                accountLabel = "test2@example.org",
            ),
        )
    }

    @Test
    fun onlyAMarkedRowWithAKnownAddressNamesItsAccount() {
        assertEquals(lri("test2@example.org"), shownAccount("test2@example.org", showAccount = true))
        // A conversation's rows, or a single account's folder: no label even when the address is known.
        assertNull(shownAccount("test2@example.org", showAccount = false))
        // An account not loaded yet, or just removed.
        assertNull(shownAccount(null, showAccount = true))
        assertNull(shownAccount(" ", showAccount = true))
        // Only bidi controls: blank once they are dropped, so no empty isolate either.
        assertNull(shownAccount("\u202E\u2066\u2069", showAccount = true))
    }

    @Test
    fun aRightToLeftAddressIsWrappedSoItCantReorderTheRow() {
        // In an LTR isolate (U+2066 … U+2069), not an embedding, so it can't reorder the preview beside it (#1728).
        assertEquals("\u2066مثال@example.org\u2069", shownAccount("مثال@example.org", showAccount = true))
        // An address like any other, IDN included, is shown as stored, in the same isolate.
        assertEquals("\u2066ü@exämple.org\u2069", shownAccount("ü@exämple.org", showAccount = true))
        // A bidi control in the address can't break out of the isolate.
        assertEquals("\u2066evil@example.org\u2069", shownAccount("\u202Eevil@example.org", showAccount = true))
    }

    @Test
    fun accountLabelsAreTheAccountsAddressesByTheirIds() {
        assertEquals(
            mapOf(1L to "test@example.org", 2L to "test2@example.org"),
            accountLabels(listOf(account(1, "test@example.org"), account(2, "test2@example.org"))),
        )
    }

    private fun account(
        id: Long,
        email: String,
    ) = AccountSummary(id = id, email = email, displayName = "Dev Mail", color = 0u)

    private fun showRow(
        density: MailboxDensity,
        message: MessageSummary = devMail,
        accountLabel: String? = "test2@example.org",
        showAccount: Boolean = message.accountId != 0L,
    ) {
        compose.setContent {
            MailcraneTheme {
                CompositionLocalProvider(LocalMailboxDensity provides density) {
                    MessageRow(
                        message = message,
                        now = now,
                        locale = Locale.UK,
                        modifier = Modifier.testTag("row"),
                        showAccount = showAccount,
                        accountLabel = accountLabel,
                    )
                }
            }
        }
    }

    private fun rowDescriptionShown() =
        compose
            .onNodeWithTag("row")
            .fetchSemanticsNode()
            .config
            .getOrNull(SemanticsProperties.ContentDescription)
            ?.single()
            .orEmpty()

    private fun rowLinesShown() =
        compose
            .onNodeWithTag("row")
            .fetchSemanticsNode()
            .config
            .getOrNull(RowLinesKey)
            .orEmpty()

    @Test
    fun aComfortableRowShowsAndReadsItsAccount() {
        showRow(MailboxDensity.COMFORTABLE)
        assertTrue(rowDescriptionShown(), rowDescriptionShown().endsWith(" Account test2@example.org."))
        assertEquals(
            listOf("Dev Mail 2 · 4", lri("test2@example.org"), "·", "Shall we meet at noon?"),
            rowLinesShown(),
        )
    }

    @Test
    fun aComfortableRowWithoutAPreviewShowsTheAccountAfterTheSubject() {
        showRow(MailboxDensity.COMFORTABLE, devMail.copy(snippet = ""))
        // On the subject's line, as in compact, not on a line of its own (#1712).
        // Its height is checked in aRowWithoutAPreviewKeepsItsHeightWithTheAccount.
        assertEquals(listOf("Dev Mail 2 · 4", lri("test2@example.org")), rowLinesShown())
    }

    @Test
    fun aRowWithoutAPreviewKeepsItsHeightWithTheAccount() {
        val bare = devMail.copy(snippet = "")
        compose.setContent {
            MailcraneTheme {
                Column(Modifier.width(360.dp)) {
                    for (density in MailboxDensity.entries) {
                        CompositionLocalProvider(LocalMailboxDensity provides density) {
                            MessageRow(
                                message = bare,
                                now = now,
                                locale = Locale.UK,
                                modifier = Modifier.testTag("plain-$density"),
                                accountLabel = null,
                            )
                            MessageRow(
                                message = bare,
                                now = now,
                                locale = Locale.UK,
                                modifier = Modifier.testTag("labelled-$density"),
                                showAccount = true,
                                accountLabel = "test2@example.org",
                            )
                        }
                    }
                }
            }
        }
        for (density in MailboxDensity.entries) {
            val plain = compose.onNodeWithTag("plain-$density").getBoundsInRoot()
            val labelled = compose.onNodeWithTag("labelled-$density").getBoundsInRoot()
            assertEquals(density.name, plain.bottom - plain.top, labelled.bottom - labelled.top)
        }
    }

    @Test
    fun aCompactRowShowsItsAccountAfterTheSubject() {
        showRow(MailboxDensity.COMPACT)
        assertTrue(rowDescriptionShown(), rowDescriptionShown().endsWith(" Account test2@example.org."))
        assertEquals(
            listOf("Dev Mail 2 · 4  ${fsi("Shall we meet at noon?")}", lri("test2@example.org")),
            rowLinesShown(),
        )
    }

    /** The drawn preview line, [line]: found in the unmerged tree by its text, for its layout. */
    private fun textLayout(line: String): TextLayoutResult {
        val results = mutableListOf<TextLayoutResult>()
        compose
            .onNode(hasText(line), useUnmergedTree = true)
            .fetchSemanticsNode()
            .config[SemanticsActions.GetTextLayoutResult]
            .action!!
            .invoke(results)
        return results.single()
    }

    /**
     * How the address on the preview line, drawn apart from the preview (#1824), is laid out: its paragraph
     * direction, and the direction of the address in it.
     */
    private fun accountLayout(address: String): Pair<ResolvedTextDirection, ResolvedTextDirection> {
        val layout = textLayout(lri(address))
        // An offset inside the address: past the LRI, on its first letter.
        return layout.getParagraphDirection(1) to layout.getBidiRunDirection(1)
    }

    @Test
    @Config(qualifiers = "ar")
    fun inAnRtlLayoutTheAddressStaysLeftToRight() {
        showRow(MailboxDensity.COMFORTABLE)
        // The preview line leads with the address in an LTR isolate (#1728), drawn apart from the preview (#1824).
        assertEquals(lri("test2@example.org"), rowLinesShown()[1])
        // Laid out left to right, the address and the preview each a paragraph of its own, in its own direction:
        // the row puts the address on the layout's start side (#1824).
        assertEquals(ResolvedTextDirection.Ltr to ResolvedTextDirection.Ltr, accountLayout("test2@example.org"))
        assertEquals(ResolvedTextDirection.Ltr, textLayout("Shall we meet at noon?").getParagraphDirection(0))
    }

    @Test
    @Config(qualifiers = "ar")
    fun inAnRtlLayoutTheLtrPreviewKeepsItsTrailingPunctuationAtItsEnd() {
        showRow(MailboxDensity.COMFORTABLE)
        val preview = "Shall we meet at noon?"
        val layout = textLayout(preview)
        // The "?" ends the English preview: in its own LTR paragraph (#1824) it resolves left to right with "noon",
        // so it's drawn after it. As a neutral between the preview and an RTL paragraph's end, it would resolve
        // right to left and go to the line's far left (#1728 review). Robolectric's legacy graphics doesn't
        // measure glyphs (every box is zero wide), so this checks the resolved direction, not where the boxes are.
        assertEquals(ResolvedTextDirection.Ltr, layout.getBidiRunDirection(preview.lastIndexOf('?')))
        assertEquals(ResolvedTextDirection.Ltr, layout.getBidiRunDirection(preview.lastIndexOf('n')))
    }

    @Test
    fun anRtlPreviewKeepsTheAddressOnTheStartSideOfAnLtrRow() {
        showRow(MailboxDensity.COMFORTABLE, devMail.copy(snippet = "שלום"))
        assertEquals(listOf(lri("test2@example.org"), "·", "שלום"), rowLinesShown().drop(1))
        // The address left to right, and the preview a paragraph of its own, right to left (#1824); the row puts
        // the address on the layout's start side, so it stays left in an LTR layout.
        assertEquals(ResolvedTextDirection.Ltr to ResolvedTextDirection.Ltr, accountLayout("test2@example.org"))
        assertEquals(ResolvedTextDirection.Rtl, textLayout("שלום").getParagraphDirection(0))
    }

    @Test
    @Config(qualifiers = "ar-w411dp-h891dp")
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun inAnRtlLayoutALongLtrPreviewKeepsItsFirstWordsOnScreen() {
        // #1824: a long English preview after the address, in an RTL layout, ran off the row's left edge, losing
        // its first words, with a wide gap after " · ". Native graphics, so the glyphs have their widths.
        val snippet =
            "This is a deliberately long English preview, " +
                "long enough to be cut off at the end. ".repeat(4)
        showRow(MailboxDensity.COMFORTABLE, devMail.copy(snippet = snippet))
        val row = compose.onNodeWithTag("row").fetchSemanticsNode().boundsInRoot
        val node = compose.onNode(hasText("This is a", substring = true), useUnmergedTree = true).fetchSemanticsNode()
        val text = node.config[SemanticsProperties.Text].joinToString("")
        val results = mutableListOf<TextLayoutResult>()
        node.config[SemanticsActions.GetTextLayoutResult].action!!.invoke(results)
        val layout = results.single()
        val first = text.indexOf("This")
        // The first word is drawn, not cut, and inside the row.
        val visibleEnd = layout.getLineEnd(0, visibleEnd = true)
        assertTrue("$text: cut at $visibleEnd", first < visibleEnd)
        val box = layout.getBoundingBox(first)
        val left = node.boundsInRoot.left + box.left
        val right = node.boundsInRoot.left + box.right
        assertTrue("first letter at $left, row from ${row.left}", left >= row.left)
        assertTrue("first letter ends at $right, row to ${row.right}", right <= row.right)
        // And the preview is cut at its own end, after its first words.
        assertTrue(layout.isLineEllipsized(0))
    }

    @Test
    fun theSeparatorIsWhatTheTemplatePutsBetweenTheAddressAndThePreview() {
        assertEquals("·", previewSeparatorOf("%1\$s · %2\$s"))
        assertEquals("50%", previewSeparatorOf("%1\$s 50%% %2\$s"))
        // A template that puts the address after the preview, text around them, or another format keeps the line
        // whole.
        assertNull(previewSeparatorOf("%2\$s · %1\$s"))
        assertNull(previewSeparatorOf("%1\$s: %2\$s."))
        assertNull(previewSeparatorOf("De %1\$s · %2\$s"))
        assertNull(previewSeparatorOf("%1\$s %d %2\$s"))
    }

    @Test
    @Config(qualifiers = "ar-w411dp-h891dp", fontScale = 2.0f)
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun inAnRtlLayoutALongAddressAtLargeTextLeavesRoomForThePreview() {
        // #1824 self-review: the address is capped and cut in the middle, so it stays on screen and the preview
        // keeps part of the line.
        val long = "averyveryverylongaccountname@subdomain.example.org"
        showRow(MailboxDensity.COMFORTABLE, accountLabel = long)
        val row = compose.onNodeWithTag("row").fetchSemanticsNode().boundsInRoot
        val address = compose.onNode(hasText(lri(long)), useUnmergedTree = true).fetchSemanticsNode().boundsInRoot
        assertTrue("address $address, row $row", address.left >= row.left && address.right <= row.right)
        val preview = textLayout("Shall we meet at noon?")
        assertTrue("no preview drawn", preview.getLineEnd(0, visibleEnd = true) > 0)
    }

    @Test
    fun aPreviewOfOnlyBidiControlsCountsAsNone() {
        showRow(MailboxDensity.COMFORTABLE, devMail.copy(snippet = "\u202E\u200E "))
        // No " · " before an empty isolate: the address follows the subject, as with no preview.
        assertEquals(listOf("Dev Mail 2 · 4", lri("test2@example.org")), rowLinesShown())
    }

    @Test
    fun aBlankPreviewDrawsNoEmptyLine() {
        showRow(MailboxDensity.COMFORTABLE, devMail.copy(snippet = "\u00A0 "), accountLabel = null, showAccount = false)
        assertEquals(listOf("Dev Mail 2 · 4"), rowLinesShown())
    }

    @Test
    fun aRowThatDoesntMarkItsAccountIsUnchanged() {
        showRow(MailboxDensity.COMFORTABLE, showAccount = false)
        assertTrue(rowDescriptionShown(), "Account" !in rowDescriptionShown())
        assertEquals(listOf("Dev Mail 2 · 4", "Shall we meet at noon?"), rowLinesShown())
    }

    @Test
    fun aRemovedAccountFallsBackToTheDotAlone() {
        showRow(MailboxDensity.COMPACT, accountLabel = null)
        assertTrue(rowDescriptionShown(), "Account" !in rowDescriptionShown())
        assertEquals(listOf("Dev Mail 2 · 4  ${fsi("Shall we meet at noon?")}"), rowLinesShown())
    }

    @Test
    fun aLongAddressAtLargeTextKeepsTheRowItsHeight() {
        val long = "a".repeat(64) + "@" + "very-long-subdomain.".repeat(4) + "example.org"
        compose.setContent {
            MailcraneTheme {
                CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, 2f)) {
                    Column(Modifier.width(360.dp)) {
                        for (density in MailboxDensity.entries) {
                            CompositionLocalProvider(LocalMailboxDensity provides density) {
                                MessageRow(
                                    message = devMail,
                                    now = now,
                                    locale = Locale.UK,
                                    modifier = Modifier.testTag("plain-$density"),
                                    accountLabel = null,
                                )
                                MessageRow(
                                    message = devMail,
                                    now = now,
                                    locale = Locale.UK,
                                    modifier = Modifier.testTag("labelled-$density"),
                                    accountLabel = long,
                                )
                            }
                        }
                    }
                }
            }
        }
        for (density in MailboxDensity.entries) {
            val plain = compose.onNodeWithTag("plain-$density").getBoundsInRoot()
            val labelled = compose.onNodeWithTag("labelled-$density").getBoundsInRoot()
            // One line, cut at its end: no extra line, and the row no wider than the screen.
            assertEquals(density.name, plain.bottom - plain.top, labelled.bottom - labelled.top)
            assertEquals(density.name, plain.right - plain.left, labelled.right - labelled.left)
        }
    }

    @Test
    fun searchAcrossEveryAccountNamesEachResultsAccount() {
        val accounts = listOf(account(1, "test@example.org"), account(2, "test2@example.org"))
        val first = devMail.copy(id = 10, subject = "First", accountId = 1)
        val second = devMail.copy(id = 11, subject = "Second", accountId = 2)
        // A single account's search: its results carry no account, so they don't name it.
        val single = devMail.copy(id = 12, subject = "Single", accountId = 0)
        compose.setContent {
            MailcraneTheme {
                SearchContent(
                    state = SearchState(query = "dev", results = listOf(first, second, single), resultsQuery = "dev"),
                    recent = emptyList(),
                    onQueryChange = {},
                    onSubmit = {},
                    onRecent = {},
                    onClearRecent = {},
                    onOpenMessage = {},
                    onBack = {},
                    chips = SearchChipActions(accounts = accounts),
                )
            }
        }
        val descriptions =
            compose
                .onAllNodes(hasContentDescription("From Dev Mail.", substring = true))
                .fetchSemanticsNodes()
                .map { it.config[SemanticsProperties.ContentDescription].single() }
        assertEquals(3, descriptions.size)

        fun of(subject: String) = descriptions.single { "Subject: $subject." in it }
        assertTrue(of("First"), of("First").endsWith(" Account test@example.org."))
        assertTrue(of("Second"), of("Second").endsWith(" Account test2@example.org."))
        // No bidi control of ours in what TalkBack reads (#1728 review).
        assertTrue(descriptions.toString(), descriptions.none { d -> d.any { it in '\u2066'..'\u2069' } })
        assertTrue(of("Single"), "Account" !in of("Single"))
    }
}
