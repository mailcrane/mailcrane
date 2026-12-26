package app.mailcrane.ui.compose

import android.app.Application
import android.text.format.Formatter
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsNotFocused
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performKeyInput
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.pressKey
import androidx.compose.ui.test.requestFocus
import androidx.compose.ui.test.swipe
import androidx.compose.ui.test.withKeyDown
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.DpRect
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.RecipientProblem
import app.mailcrane.core.ReplyKind
import app.mailcrane.ui.components.ReadableMaxWidth
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class ComposeContentTest {
    @get:Rule
    val compose = createComposeRule()

    private val one = listOf(AccountSummary(1, "ann@example.org", "Ann"))

    private fun show(
        state: ComposeUiState,
        actions: ComposeActions = ComposeActions(),
    ) = compose.setContent { MailcraneTheme { ComposeContent(state, actions) } }

    /**
     * #3019: "Forgot the attachment?" shows its question with its title as a heading; "Add attachment" and "Send
     * anyway" each do their own thing, and each has a 48 dp touch target.
     */
    @Test
    fun forgotAttachmentAsksAndEachButtonDoesItsThing() {
        val done = mutableListOf<String>()
        show(
            ComposeUiState(accounts = one, fromAccountId = 1, forgotAttachment = ForgotAttachmentPrompt()),
            ComposeActions(
                onSendWithoutAttachment = { done += "send" },
                onAddForgottenAttachment = { done += "add" },
                onCancelForgotAttachment = { done += "cancel" },
            ),
        )
        compose.onNodeWithTag("compose-forgot-attachment").assertIsDisplayed()
        compose
            .onNodeWithText("Forgot the attachment?")
            .assert(SemanticsMatcher.keyIsDefined(SemanticsProperties.Heading))
        for (label in listOf("Add attachment", "Send anyway")) {
            val touch = compose.onNodeWithText(label).fetchSemanticsNode().touchBoundsInRoot
            val minPx = with(compose.density) { 48.dp.toPx() }
            assertTrue("$label touch target ${touch.height} px", touch.height >= minPx - 0.5f)
        }
        compose.onNodeWithText("Add attachment").performClick()
        compose.onNodeWithText("Send anyway").performClick()
        assertEquals(listOf("add", "send"), done)
    }

    @Test
    fun noForgotAttachmentQuestionWithoutAPrompt() {
        show(ComposeUiState(accounts = one, fromAccountId = 1))
        compose.onNodeWithTag("compose-forgot-attachment").assertDoesNotExist()
    }

    @Test
    fun sendIsDisabledWithoutAValidRecipient() {
        val invalid = RecipientChip("nope", "", "", RecipientProblem.MISSING_AT)
        show(ComposeUiState(accounts = one, fromAccountId = 1, to = RecipientFieldState(chips = listOf(invalid))))
        compose.onNodeWithContentDescription("Send").assertIsNotEnabled()
        // Invalid chips are announced as such, not only coloured.
        compose.onNodeWithContentDescription("\u2068nope\u2069, not a valid email address").assertIsDisplayed()
    }

    /** #2574: a To or Cc address that isn't valid keeps the draft on this device, and the screen says which one. */
    @Test
    fun anInvalidRecipientSaysTheDraftIsNotSynced() {
        val bad = RecipientChip("bo", "", "", RecipientProblem.MISSING_AT)
        val good = RecipientChip("Bob <bob@example.net>", "Bob", "bob@example.net", null)
        val note = "Not synced: this draft stays on this device until you fix or remove “\u2068bo\u2069”."
        val bccNote = "Fix or remove “\u2068bo\u2069”: it isn’t a valid address."
        var state by mutableStateOf(
            ComposeUiState(
                accounts = one,
                fromAccountId = 1,
                showCcBcc = true,
                to = RecipientFieldState(chips = listOf(good)),
                cc = RecipientFieldState(chips = listOf(bad)),
            ),
        )
        compose.setContent { MailcraneTheme { ComposeContent(state, ComposeActions()) } }
        compose.onNodeWithTag("compose-draft-not-synced").assertTextEquals(note)

        // Bcc is never in the server copy: it holds nothing back, so it gets its own line (#2619).
        state = state.copy(cc = RecipientFieldState(), bcc = RecipientFieldState(chips = listOf(bad)))
        compose.onNodeWithTag("compose-draft-not-synced").assertDoesNotExist()
        compose.onNodeWithTag("compose-bcc-invalid").assertTextEquals(bccNote)
        state = state.copy(to = RecipientFieldState(chips = listOf(good, bad)))
        compose.onNodeWithTag("compose-draft-not-synced").assertTextEquals(note)
        compose.onNodeWithTag("compose-bcc-invalid").assertDoesNotExist()
        state = state.copy(to = RecipientFieldState(chips = listOf(good)), bcc = RecipientFieldState())
        compose.onNodeWithTag("compose-bcc-invalid").assertDoesNotExist()

        // Typing an address never shows it: each step on the way is half an address (#2609 review). Leaving the
        // field makes the text a chip, which counts as above.
        for (typed in listOf("b", "bo", "bob@", "bob@example.", "bob@example.org")) {
            state =
                state.copy(
                    to =
                        RecipientFieldState(
                            chips = listOf(good),
                            input = typed,
                            inputValid =
                                '.' in typed.substringAfter('@', ""),
                        ),
                )
            compose.onNodeWithTag("compose-draft-not-synced").assertDoesNotExist()
        }

        // A chip that's only one too many parses on its own, and the core uploads it.
        val extra = RecipientChip("x@example.org", "", "x@example.org", RecipientProblem.TOO_MANY)
        state = state.copy(to = RecipientFieldState(chips = listOf(good, extra)))
        compose.onNodeWithTag("compose-draft-not-synced").assertDoesNotExist()
    }

    /** #2619: a bad Bcc-only entry is named, the first of two; the draft isn't said to be unsynced. */
    @Test
    fun anInvalidBccOnlyRecipientIsNamedWithoutNotSynced() {
        val good = RecipientChip("Bob <bob@example.net>", "Bob", "bob@example.net", null)
        val first = RecipientChip("bo", "", "", RecipientProblem.MISSING_AT)
        val second = RecipientChip("zed", "", "", RecipientProblem.MISSING_AT)
        val extra = RecipientChip("x@example.org", "", "x@example.org", RecipientProblem.TOO_MANY)
        val state =
            ComposeUiState(
                accounts = one,
                fromAccountId = 1,
                showCcBcc = true,
                to = RecipientFieldState(chips = listOf(good)),
                bcc = RecipientFieldState(chips = listOf(extra, first, second)),
            )
        assertEquals(null, state.unsyncedRecipient())
        assertEquals("bo", state.invalidBccRecipient())
        val withCc = state.copy(cc = RecipientFieldState(chips = listOf(second)))
        assertEquals("zed", withCc.unsyncedRecipient())
        assertEquals(null, withCc.invalidBccRecipient())
        show(state)
        compose
            .onNodeWithTag("compose-bcc-invalid")
            .assertTextEquals("Fix or remove “\u2068bo\u2069”: it isn’t a valid address.")
        compose.onNodeWithTag("compose-draft-not-synced").assertDoesNotExist()
        // Send stays on with a valid To, as for a bad To or Cc entry: tapping it shows the invalid-recipients banner.
        compose.onNodeWithContentDescription("Send").assertIsEnabled()
    }

    @Test
    fun sendIsEnabledWithAValidRecipient() {
        var sent = 0
        val chip = RecipientChip("Bob <bob@example.net>", "Bob", "bob@example.net", null)
        show(
            ComposeUiState(accounts = one, fromAccountId = 1, to = RecipientFieldState(chips = listOf(chip))),
            ComposeActions(onSend = { sent++ }),
        )
        compose.onNodeWithContentDescription("Send").assertIsEnabled().performClick()
        assertEquals(1, sent)
    }

    @Test
    fun fromPickerAndCcBccAreHiddenUntilNeeded() {
        show(ComposeUiState(accounts = one, fromAccountId = 1))
        compose.onNodeWithText("From").assertDoesNotExist()
        compose.onNodeWithText("Cc").assertDoesNotExist()
        compose.onNodeWithText("Cc/Bcc").assertIsDisplayed()
    }

    @Test
    fun fromPickerShowsWithSeveralAccounts() {
        val two = one + AccountSummary(2, "ann@example.net", "")
        show(ComposeUiState(accounts = two, fromAccountId = 2, showCcBcc = true))
        compose.onNodeWithText("From").assertIsDisplayed()
        // The address between U+2066 and U+2069 (an LTR isolate), as the From line shows it (#1449).
        compose.onNodeWithText("\u2066ann@example.net\u2069").assertIsDisplayed()
        compose.onNodeWithText("Bcc").assertIsDisplayed()
    }

    @OptIn(ExperimentalTestApi::class)
    @Test
    fun tabLeavesTheFromPicker() {
        // Read-only, but multi-line (#1381): Tab must still move on. Compose's own handling does it, since a
        // read-only field takes no typed tab; this guards that it stays so.
        val two = one + AccountSummary(2, "ann@example.net", "")
        show(ComposeUiState(accounts = two, fromAccountId = 2))
        val from = compose.onNodeWithText("From")
        from.requestFocus()
        from.performKeyInput { pressKey(Key.Tab) }
        compose.waitForIdle()
        from.assertIsNotFocused()
    }

    /** Shift+Tab from the body in the whole screen, with formatting on or off: the chip just above it (#1381). */
    @OptIn(ExperimentalTestApi::class)
    private fun shiftTabFromTheBodyGoesToTheChip(plainTextOnly: Boolean) {
        show(ComposeUiState(accounts = one, fromAccountId = 1, subject = "Hi", plainTextOnly = plainTextOnly))
        val body = compose.onNodeWithTag("compose-body")
        body.requestFocus()
        body.performKeyInput { withKeyDown(Key.ShiftLeft) { pressKey(Key.Tab) } }
        compose.waitForIdle()
        compose.onNodeWithTag("compose-subject").assertIsNotFocused()
        compose.onNodeWithText("Plain text").assertIsFocused()
    }

    @Test
    fun shiftTabFromTheBodyGoesBackToThePlainTextChip() = shiftTabFromTheBodyGoesToTheChip(plainTextOnly = false)

    @Test
    fun shiftTabFromThePlainBodyGoesBackToThePlainTextChip() = shiftTabFromTheBodyGoesToTheChip(plainTextOnly = true)

    @Test
    fun discardDialogAsksBeforeLosingContent() {
        var discarded = 0
        var kept = 0
        show(
            ComposeUiState(accounts = one, fromAccountId = 1, body = "Draft", confirmingDiscard = true),
            ComposeActions(onConfirmDiscard = { discarded++ }, onKeepEditing = { kept++ }),
        )
        compose.onNodeWithText("Discard draft?").assertIsDisplayed()
        compose.onNodeWithText("Keep editing").performClick()
        compose.onNodeWithText("Discard").performClick()
        assertEquals(1, kept)
        assertEquals(1, discarded)
    }

    @Test
    fun failureShowsTheErrorAndKeepsTheMessage() {
        show(ComposeUiState(accounts = one, fromAccountId = 1, body = "Still here", error = ComposeError.TIMEOUT))
        compose.onNodeWithText("The outgoing mail server took too long to answer.").assertIsDisplayed()
        compose.onNodeWithText("Your message is still here.").assertIsDisplayed()
        compose.onNodeWithText("Still here").assertIsDisplayed()
    }

    /** #340: on a phone-width bar the title stays on one line, and the moved actions are in the menu. */
    @Test
    // A small phone; Robolectric's default screen is narrower than any current phone.
    @Config(qualifiers = "w360dp-h800dp")
    // Real font measurement, so "fits on one line" means what it would on a phone.
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun titleStaysOnOneLineAndMoreOptionsHoldsScheduleAndDiscard() {
        var discarded = 0
        val chip = RecipientChip("Bob <bob@example.net>", "Bob", "bob@example.net", null)
        compose.setContent {
            MailcraneTheme {
                // A small phone: 360 dp wide.
                Box(Modifier.width(360.dp)) {
                    ComposeContent(
                        ComposeUiState(
                            accounts = one,
                            fromAccountId = 1,
                            to = RecipientFieldState(chips = listOf(chip)),
                        ),
                        ComposeActions(onDiscard = { discarded++ }),
                    )
                }
            }
        }
        val title = compose.onNodeWithText("New message").fetchSemanticsNode()
        val layout = mutableListOf<TextLayoutResult>()
        title.config[SemanticsActions.GetTextLayoutResult].action?.invoke(layout)
        assertEquals("one line", 1, layout.single().lineCount)
        assertFalse("not shortened at the default size", layout.single().isLineEllipsized(0))

        compose.onNodeWithContentDescription("Discard").assertDoesNotExist()
        compose.onNodeWithContentDescription("More options").performClick()
        compose.onNodeWithText("Schedule send").assertIsEnabled()
        compose.onNodeWithText("Discard").performClick()
        assertEquals(1, discarded)
    }

    @Test
    fun theMessageWaitsWhileADraftOrReplyLoads() {
        // #435: read-only with an announced loading indicator, then editable once the load lands.
        var state by mutableStateOf(
            ComposeUiState(accounts = one, fromAccountId = 1, loadingContent = true),
        )
        compose.setContent { MailcraneTheme { ComposeContent(state, ComposeActions()) } }
        compose.onNodeWithTag("compose-body").assertIsNotEnabled()
        compose.onNodeWithContentDescription("Loading the message…").assertIsDisplayed()
        state = state.copy(loadingContent = false)
        compose.waitForIdle()
        compose.onNodeWithTag("compose-body").assertIsEnabled()
        assertEquals(0, compose.onAllNodesWithTag("compose-loading").fetchSemanticsNodes().size)
    }

    @Test
    fun theTitleSaysWhatIsBeingWritten() {
        // #1392: a reply, a forward and an opened draft aren't "New message". The forward is still loading, as
        // it is for the first moments, and already has its title.
        val base = ComposeUiState(accounts = one, fromAccountId = 1)
        var state by mutableStateOf(base)
        compose.setContent { MailcraneTheme { ComposeContent(state, ComposeActions()) } }
        compose.onNodeWithText("New message").assertIsDisplayed()
        state = base.copy(prefilledFor = ReplyRequest(7, ReplyKind.REPLY, "On …"))
        compose.waitForIdle()
        compose.onNodeWithText("Reply").assertIsDisplayed()
        state = base.copy(prefilledFor = ReplyRequest(7, ReplyKind.REPLY_ALL, "On …"))
        compose.waitForIdle()
        compose.onNodeWithText("Reply all").assertIsDisplayed()
        val forward = ReplyRequest(7, ReplyKind.FORWARD, "Forwarded message:")
        state = base.copy(prefilledFor = forward, loadingContent = true)
        compose.waitForIdle()
        compose.onNodeWithText("Forward").assertIsDisplayed()
        state = base.copy(openedDraft = DraftRequest(draftId = 3))
        compose.waitForIdle()
        compose.onNodeWithText("Draft").assertIsDisplayed()
    }

    private val resources get() = ApplicationProvider.getApplicationContext<Application>().resources

    @Test
    fun filesStillReadShowARowThatSaysWhySendWaits() {
        // #1959: a share of two files and a pick of one, still read: one row with the count, read out by TalkBack,
        // and Send off.
        val bob = RecipientChip("bob@example.net", "", "bob@example.net", null)
        show(
            ComposeUiState(
                accounts = one,
                fromAccountId = 1,
                to = RecipientFieldState(chips = listOf(bob)),
                sharedFiles = listOf("content://org.example/1", "content://org.example/2"),
                pickedFiles = listOf("content://org.example/3"),
            ),
        )
        compose.onNodeWithTag("compose-reading-files").assertIsDisplayed()
        compose
            .onNode(
                hasText(resources.getQuantityString(R.plurals.compose_reading_files, 3, 3)) and
                    SemanticsMatcher.expectValue(SemanticsProperties.LiveRegion, LiveRegionMode.Polite),
            ).assertIsDisplayed()
        compose.onNodeWithContentDescription("Send").assertIsNotEnabled()
    }

    @Test
    fun aCloseThatWaitsForTheFilesSaysTheDraftIsSavedOnceTheyreIn() {
        // #1959: Back during the read isn't left looking ignored.
        show(
            ComposeUiState(
                accounts = one,
                fromAccountId = 1,
                pickedFiles = listOf("content://org.example/3"),
                closeWhenRead = true,
            ),
        )
        compose
            .onNodeWithText(resources.getQuantityString(R.plurals.compose_reading_files_closing, 1, 1))
            .assertIsDisplayed()
    }

    @Test
    fun noRowOnceTheFilesAreIn() {
        showForm()
        assertEquals(0, compose.onAllNodesWithTag("compose-reading-files").fetchSemanticsNodes().size)
    }

    @Test
    fun refusedFilesAreNamedWithWhyUntilTheNoticeIsClosed() {
        // #1315: nothing attached, and the notice still shows; sizes as the chips format them.
        val context = ApplicationProvider.getApplicationContext<Application>()
        val size = { bytes: Long -> Formatter.formatShortFileSize(context, bytes) }
        val refused =
            listOf(
                // Just over the limit: its size must not round to the limit's own "35 MB".
                RefusedFile("huge.bin", RefusedReason.TOO_LARGE, 35_300_000),
                RefusedFile("stream.bin", RefusedReason.TOO_LARGE),
                RefusedFile("gone.txt", RefusedReason.UNREADABLE),
            )
        var state by mutableStateOf(ComposeUiState(accounts = one, fromAccountId = 1, attachNotice = refused))
        compose.setContent {
            MailcraneTheme {
                ComposeContent(
                    state,
                    ComposeActions(onDismissAttachNotice = { state = state.copy(attachNotice = null) }),
                )
            }
        }
        val limit = size(MAX_ATTACHMENT_BYTES)
        compose.onNodeWithText("3 files weren’t attached", substring = true).assertIsDisplayed()
        val exact = Formatter.formatFileSize(context, 35_300_000)
        val huge = context.getString(R.string.compose_attach_refused_size, "\u2068huge.bin\u2069", exact, limit)
        compose.onNodeWithText(huge, substring = true).assertIsDisplayed()
        assertTrue(huge, "35.30 MB" in huge && "35 MB at most" in huge)
        compose
            .onNodeWithText(
                context.getString(R.string.compose_attach_refused_large, "\u2068stream.bin\u2069", limit),
                substring = true,
            ).assertIsDisplayed()
        // Each name between U+2068 and U+2069 (bidi isolates), as the notice shows it (#1449).
        compose
            .onNodeWithText(
                context.getString(R.string.compose_attach_refused_unreadable, "\u2068gone.txt\u2069"),
                substring = true,
            ).assertIsDisplayed()
        // Read out by TalkBack when it appears.
        compose
            .onNode(
                hasText("3 files weren’t attached", substring = true) and
                    SemanticsMatcher.expectValue(SemanticsProperties.LiveRegion, LiveRegionMode.Polite),
            ).assertExists()
        compose.onNodeWithContentDescription("Dismiss notice").performClick()
        compose.waitForIdle()
        assertEquals(0, compose.onAllNodesWithTag("compose-attach-notice").fetchSemanticsNodes().size)
    }

    @Test
    fun linksLeftOutBeforeComposeAreCountedOnceInTheNotice() {
        // #1956 review: with no refused file, the first line counts them; "and 9 more" would count them twice.
        var state by mutableStateOf(ComposeUiState(accounts = one, fromAccountId = 1, attachDropped = 9))
        compose.setContent { MailcraneTheme { ComposeContent(state, ComposeActions()) } }
        compose.onNodeWithText("9 files weren’t attached").assertIsDisplayed()
        assertEquals(0, compose.onAllNodesWithText("more", substring = true).fetchSemanticsNodes().size)
        // With a refused file of its own, the rest follow as "and N more".
        state = state.copy(attachNotice = listOf(RefusedFile("gone.txt", RefusedReason.UNREADABLE)))
        compose.waitForIdle()
        compose.onNodeWithText("10 files weren’t attached").assertIsDisplayed()
        compose.onNodeWithText("and 9 more files weren’t attached").assertIsDisplayed()
    }

    @Test
    fun sendingSaysSoInWordsWithAProgressBar() {
        // #1314: not only a spinner inside the Send button.
        var state by mutableStateOf(ComposeUiState(accounts = one, fromAccountId = 1))
        compose.setContent { MailcraneTheme { ComposeContent(state, ComposeActions()) } }
        assertEquals(0, compose.onAllNodesWithTag("compose-sending").fetchSemanticsNodes().size)
        state = state.copy(sending = true)
        compose.waitForIdle()
        compose.onNodeWithText("Sending…").assertIsDisplayed()
        compose.onNodeWithTag("compose-sending-bar", useUnmergedTree = true).assertIsDisplayed()
        // One live region, so it's read once.
        compose
            .onNodeWithTag("compose-sending")
            .assert(SemanticsMatcher.expectValue(SemanticsProperties.LiveRegion, LiveRegionMode.Polite))
        state = state.copy(sending = false)
        compose.waitForIdle()
        assertEquals(0, compose.onAllNodesWithTag("compose-sending").fetchSemanticsNodes().size)
    }

    /** The form's parts, laid out: the To field, the Subject field, the formatting row and the body (#1451). */
    private fun formParts(): List<DpRect> =
        listOf("compose-recipient-to", "compose-subject", "rich-toolbar", "compose-body").map {
            compose.onNodeWithTag(it).getUnclippedBoundsInRoot()
        }

    private val DpRect.wide: Float get() = (right - left).value

    private fun showForm(body: String = "Hello") = show(ComposeUiState(accounts = one, fromAccountId = 1, body = body))

    /** #1451: on a wide screen the form keeps to a readable width, centred, every part on the same column. */
    @Test
    @Config(qualifiers = "w1280dp-h800dp")
    fun onAWideScreenTheFormKeepsToAReadableWidthCentred() {
        showForm()
        val screen = compose.onRoot().getUnclippedBoundsInRoot().wide
        val parts = formParts()
        val body = parts.last()
        assertTrue("body ${body.wide} dp at most $ReadableMaxWidth", body.wide <= ReadableMaxWidth.value + 0.5f)
        assertTrue("body ${body.wide} dp uses the readable width", body.wide >= ReadableMaxWidth.value - 0.5f)
        assertEquals("centred", body.left.value, screen - body.right.value, 1f)
        for (part in parts) {
            assertEquals("same start edge", body.left.value, part.left.value, 0.5f)
            assertEquals("same width", body.wide, part.wide, 0.5f)
        }
    }

    /** #1451: a phone and a small tablet keep the whole width, as before. */
    @Test
    @Config(qualifiers = "w360dp-h800dp")
    fun onAPhoneTheFormUsesTheWholeWidth() = assertFormFillsTheScreen()

    @Test
    @Config(qualifiers = "w600dp-h900dp")
    fun onASmallTabletTheFormUsesTheWholeWidth() = assertFormFillsTheScreen()

    private fun assertFormFillsTheScreen() {
        showForm()
        val screen = compose.onRoot().getUnclippedBoundsInRoot().wide
        for (part in formParts()) {
            assertEquals("starts at the edge", 0f, part.left.value, 0.5f)
            assertEquals("whole width", screen, part.wide, 0.5f)
        }
    }

    /** #1451: the side margins belong to the scrolling form, so a swipe there scrolls it. */
    @Test
    @Config(qualifiers = "w1280dp-h800dp")
    fun aSwipeInTheSideMarginScrollsTheForm() {
        showForm(body = (1..80).joinToString("\n") { "Line $it" })
        val before = compose.onNodeWithTag("compose-subject").getUnclippedBoundsInRoot().top
        compose.onRoot().performTouchInput {
            // 20 px from the start edge: well outside the 720 dp column.
            swipe(Offset(20f, height * 0.8f), Offset(20f, height * 0.3f), durationMillis = 300)
        }
        compose.waitForIdle()
        val after = compose.onNodeWithTag("compose-subject").getUnclippedBoundsInRoot().top
        assertTrue("scrolled: $before -> $after", after < before)
    }
}
