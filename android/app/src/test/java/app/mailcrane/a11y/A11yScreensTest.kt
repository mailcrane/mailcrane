package app.mailcrane.a11y

import android.app.Application
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.width
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.SnackbarHostState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.AttachmentInfo
import app.mailcrane.core.FolderRole
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.MessageAddress
import app.mailcrane.core.MessageBody
import app.mailcrane.core.MessageDetail
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.settings.AboutContent
import app.mailcrane.settings.ActionDraft
import app.mailcrane.settings.ActionKind
import app.mailcrane.settings.AppVersion
import app.mailcrane.settings.ConditionDraft
import app.mailcrane.settings.ConditionKind
import app.mailcrane.settings.RuleDraft
import app.mailcrane.settings.RuleEditor
import app.mailcrane.settings.RulesList
import app.mailcrane.settings.RulesState
import app.mailcrane.settings.SETTINGS_GROUPS
import app.mailcrane.settings.SettingsContent
import app.mailcrane.settings.SettingsScreenId
import app.mailcrane.settings.groups.GroupSections
import app.mailcrane.settings.groups.GroupSettings
import app.mailcrane.settings.groups.SettingsGroupScreen
import app.mailcrane.ui.compose.ComposeActions
import app.mailcrane.ui.compose.ComposeContent
import app.mailcrane.ui.compose.ComposeUiState
import app.mailcrane.ui.folders.ManageFoldersContent
import app.mailcrane.ui.folders.ManageFoldersState
import app.mailcrane.ui.message.MessageContent
import app.mailcrane.ui.message.MessageState
import app.mailcrane.ui.message.REPLY_STACKED
import app.mailcrane.ui.message.ReplyBar
import app.mailcrane.ui.message.ReplyButton
import app.mailcrane.ui.message.ShrunkLabel
import app.mailcrane.ui.messagelist.MessageListContent
import app.mailcrane.ui.messagelist.MessageListState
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
import java.text.BreakIterator
import java.time.ZonedDateTime
import java.util.Locale

/**
 * The main screens pass [assertAccessible] at normal size and at the largest font scale, 200 %
 * (M6-01). A typical phone-sized window. Native graphics, so text is measured as on a device and its line
 * breaks are real (#1048): legacy graphics lays text out on one line.
 */
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "w411dp-h891dp")
class A11yScreensTest {
    @get:Rule
    val compose = createComposeRule()

    private val now = ZonedDateTime.now().toEpochSecond()

    /** The font scale the content is shown at; changed between the two checks. */
    private var fontScale by mutableFloatStateOf(1f)

    private fun show(content: @Composable () -> Unit) =
        compose.setContent {
            val base = LocalDensity.current
            CompositionLocalProvider(LocalDensity provides Density(base.density, fontScale)) {
                MailcraneTheme { content() }
            }
        }

    private fun message(id: Long) =
        MessageSummary(
            priority = Priority.NORMAL,
            id = id,
            fromName = "Sender with a fairly long name $id",
            fromAddr = "sender$id@example.org",
            subject = "A subject long enough to need more than one line at large sizes $id",
            snippet = "The first words of the message, which may run on for a while",
            date = now - id * 3600,
            isSeen = id % 2 == 0L,
            isFlagged = id == 1L,
            hasAttachments = id == 2L,
        )

    private val detail =
        MessageDetail(
            priority = Priority.NORMAL,
            id = 1,
            folderId = 7,
            from = MessageAddress("Ana Example", "ana@example.org"),
            to = listOf(MessageAddress("Bob", "bob@example.com")),
            cc = emptyList(),
            date = now,
            subject = "Plans for the week, and a subject long enough to wrap",
            isSeen = true,
            isFlagged = false,
            body = MessageBody.Plain("Hello Bob,\n\nSee you at lunch on Thursday.\n\nAna"),
            attachments = listOf(AttachmentInfo("agenda.pdf", "application/pdf", 20_000u, "2")),
        )

    private val folders =
        listOf(
            FolderSummary(1, "INBOX", FolderRole.INBOX, 0u, 3u),
            FolderSummary(2, "Sent", FolderRole.SENT, 0u, 0u),
            FolderSummary(3, "Projects", null, 0u, 0u, canChange = true),
            FolderSummary(4, "2026", null, 1u, 0u, canChange = true),
        )

    /** Shows [content] once, then checks it at 100 % and at 200 %. */
    private fun checkAtBothScales(
        screen: String,
        known: Set<String> = emptySet(),
        content: @Composable () -> Unit,
    ) {
        show(content)
        val found = mutableSetOf<String>()
        for (scale in listOf(1f, 2f)) {
            fontScale = scale
            compose.waitForIdle()
            // Checked: this loop rendered each scale but never asserted anything (since #329, found by #995).
            found += compose.assertAccessible("$screen at ${scale}x", known = known)
        }
        // A known problem that's gone (its fix landed) is taken out of the list, not left to hide a regression.
        assertEquals("known problems no longer found on $screen", emptySet<String>(), known - found)
    }

    @Test
    fun messageList() =
        checkAtBothScales("messageList") {
            run {
                MessageListContent(
                    state = MessageListState(messages = (1L..5L).map(::message), isLoading = false),
                    title = "Inbox",
                    snackbar = SnackbarHostState(),
                    onRefresh = {},
                    onLoadMore = {},
                    onOpenFolders = {},
                    onCompose = {},
                    onOpenSearch = {},
                )
            }
        }

    @Test
    fun message() =
        checkAtBothScales("message") {
            run {
                MessageContent(
                    state = MessageState.Ready(detail, remoteAllowed = false),
                    onBack = {},
                    onRetry = {},
                    onLoadRemoteImages = {},
                    inlinePart = { null },
                    onOpenLink = {},
                    folders = folders,
                )
            }
        }

    /** A folder with a 40-character name (#1050). */
    private val longFolder =
        FolderSummary(
            id = 9,
            displayName = "Quarterly reports from the regional teams",
            role = null,
            depth = 0u,
            unreadCount = 0u,
            canChange = true,
        )

    /** #1050: on a 320 dp screen at 2.0, the reply bar's buttons wrap to a new line rather than squeezing a label. */
    @Test
    fun messageOnANarrowScreen() =
        checkAtBothScales("message at 320 dp") {
            Box(Modifier.width(320.dp)) {
                MessageContent(
                    state = MessageState.Ready(detail, remoteAllowed = false),
                    onBack = {},
                    onRetry = {},
                    onLoadRemoteImages = {},
                    inlinePart = { null },
                    onOpenLink = {},
                    folders = folders,
                )
            }
        }

    /**
     * #1050: in a bar so narrow that a label doesn't fit beside its icon, every reply button stacks its icon above the
     * label at 2.0. Shown first at 1.0, so a width measured at the old font scale and kept would show here (#1106
     * review). There "Forward" alone is wider than its button, so its font shrinks to fit, never below 10 sp, and
     * no word breaks (#1127).
     */
    @Test
    fun replyButtonsStackInAVeryNarrowBar() {
        showLabels { Box(Modifier.width(120.dp)) { ReplyBar(onReply = {}) } }
        compose.waitForIdle()
        fontScale = 2f
        compose.waitForIdle()
        // Unmerged: each button merges its content, and a merged node keeps only the button's own tag.
        assertEquals(3, compose.onAllNodesWithTag(REPLY_STACKED, useUnmergedTree = true).fetchSemanticsNodes().size)
        compose.assertAccessible("reply bar at 120 dp", needsHeading = false)
        val forward = labelSize(replyLabels[2])
        assertTrue("Forward shrinks: $forward", forward.value < fullLabelSize.value)
        assertTrue("never below 10 sp: $forward", forward.value >= 10f)
        assertEveryButtonReadsItsWholeLabel()
    }

    /** #1127: on a 320 dp screen at 2.0 every reply label fits at its full size; the shrink is a last resort. */
    @Test
    fun replyLabelsKeepTheirSizeOnANarrowPhoneAtLargeText() {
        showLabels { Box(Modifier.width(320.dp)) { ReplyBar(onReply = {}) } }
        fontScale = 2f
        compose.waitForIdle()
        compose.assertAccessible("reply bar at 320 dp", needsHeading = false)
        for (label in replyLabels) assertEquals(label, fullLabelSize, labelSize(label))
        assertEveryButtonReadsItsWholeLabel()
    }

    /**
     * #1127: a long translation in a 240 dp bar at 2.0 breaks no word, and wraps between its words at full size
     * rather than shrinking (#1127 self-review).
     */
    @Test
    fun aLongReplyLabelBreaksNoWord() {
        showLabels {
            Box(
                Modifier.width(240.dp),
            ) { ReplyButton(R.drawable.ic_mc_reply, "Allen antworten", onClick = {}) }
        }
        fontScale = 2f
        compose.waitForIdle()
        compose.assertAccessible("long reply label at 240 dp", needsHeading = false)
        assertEquals(fullLabelSize, labelSize("Allen antworten"))
        assertTrue("on at most one line per word", layoutOf("Allen antworten").lineCount <= 2)
        assertBreaksNoWord("Allen antworten")
        assertEveryButtonReadsItsWholeLabel(listOf("Allen antworten"))
    }

    /**
     * #1127: a label too wide even at 10 sp is shortened with an ellipsis, never broken, and the button still reads
     * the whole label to TalkBack.
     */
    @Test
    fun aLabelTooWideEvenAtItsSmallestIsShortenedAndReadWhole() {
        showLabels { Box(Modifier.width(64.dp)) { ReplyButton(R.drawable.ic_mc_forward, "Forward", onClick = {}) } }
        fontScale = 2f
        compose.waitForIdle()
        compose.assertAccessible("reply button at 64 dp", needsHeading = false)
        // One control, the button, reading the whole label (the tooltip's long-press is part of it).
        val button = compose.onAllNodes(hasClickAction()).fetchSemanticsNodes().single()
        assertEquals(listOf("Forward"), button.config.getOrNull(SemanticsProperties.ContentDescription))
        assertEveryButtonReadsItsWholeLabel(listOf("Forward"))
    }

    /**
     * #1155 review: when one word is too wide even at 10 sp, only that word is shortened; the other words stay
     * whole on their own lines ("Allen" / "antwo…"), so "Reply all" never looks like "Reply". The label alone: the
     * cut button hides its children from TalkBack, which reads its description instead (tested above).
     */
    @Test
    fun aShortenedLabelKeepsTheWordsThatFit() {
        var cut = false
        showLabels {
            Box(Modifier.width(64.dp)) {
                Column { ShrunkLabel("Allen antworten", listOf("Allen", "antworten"), 10.sp, onCut = { cut = it }) }
            }
        }
        fontScale = 2f
        compose.waitForIdle()
        assertFalse("'Allen' is whole", layoutOf("Allen").isLineEllipsized(0))
        assertTrue("only 'antworten' is cut", layoutOf("antworten").isLineEllipsized(0))
        assertTrue("the button is told the label is cut", cut)
    }

    private val replyLabels: List<String>
        get() {
            val app = ApplicationProvider.getApplicationContext<Application>()
            return listOf(R.string.message_reply, R.string.message_reply_all, R.string.message_forward)
                .map(app::getString)
        }

    private var fullLabelSize: TextUnit = TextUnit.Unspecified
    private var fullStyle: TextStyle = TextStyle.Default

    /**
     * [show], noting the theme's button text style (labelLarge, which TextButton sets) as [fullStyle] and its size
     * as [fullLabelSize].
     */
    private fun showLabels(content: @Composable () -> Unit) =
        show {
            fullStyle = MaterialTheme.typography.labelLarge
            fullLabelSize = fullStyle.fontSize
            content()
        }

    /** The layout of the Text showing exactly [label] (unmerged), as drawn. */
    private fun layoutOf(label: String): TextLayoutResult {
        val node = compose.onAllNodesWithText(label, useUnmergedTree = true).fetchSemanticsNodes().single()
        val results = mutableListOf<TextLayoutResult>()
        node.config[SemanticsActions.GetTextLayoutResult].action!!.invoke(results)
        return results.single()
    }

    /**
     * The font size [label] is drawn at: its layout's, as the reply button passes the size it picked as fontSize
     * (#1155 review: a width ratio is wrong for a Text that wraps, whose width is the button's).
     */
    private fun labelSize(label: String): TextUnit = layoutOf(label).layoutInput.style.fontSize

    /** [label]'s lines end only where a line may break (#1155 review): no word is split across two lines. */
    private fun assertBreaksNoWord(label: String) {
        val layout = layoutOf(label)
        val breaks = BreakIterator.getLineInstance(Locale.getDefault()).apply { setText(label) }
        for (line in 0 until layout.lineCount - 1) {
            val end = layout.getLineEnd(line)
            assertTrue("line $line of '$label' ends at $end, inside a word", breaks.isBoundary(end))
        }
    }

    /** TalkBack: every label in [labels] is read whole by one of the buttons (merged text or description). */
    private fun assertEveryButtonReadsItsWholeLabel(labels: List<String> = replyLabels) {
        // Whole labels, not substrings: "Reply" isn't read by a button that says "Reply all" (#1155 review).
        val read =
            compose.onAllNodes(hasClickAction()).fetchSemanticsNodes().map { node ->
                val c = node.config
                c.getOrNull(SemanticsProperties.ContentDescription).orEmpty() +
                    c.getOrNull(SemanticsProperties.Text).orEmpty().map { it.text }
            }
        for (label in labels) assertTrue("$label is read whole: $read", read.any { label in it })
    }

    /** #995: the remote-images banner and the reply bar wrap between words at large text. */
    @Test
    fun messageWithTheRemoteImagesBanner() =
        checkAtBothScales("message with the remote-images banner") {
            run {
                MessageContent(
                    state =
                        MessageState.Ready(
                            detail.copy(
                                body =
                                    MessageBody.Html(
                                        html = "<p>Hello</p>",
                                        remoteBlocked = 2u,
                                        trackersRemoved = 0u,
                                        trackers = emptyList(),
                                        links = emptyList(),
                                    ),
                            ),
                            remoteAllowed = false,
                        ),
                    onBack = {},
                    onRetry = {},
                    onLoadRemoteImages = {},
                    inlinePart = { null },
                    onOpenLink = {},
                    folders = folders,
                )
            }
        }

    /**
     * #728: the rule editor's condition and Then rows, Remove included, wrap between words. A just-added condition's
     * empty field shows its "Contains" label full size, which broke mid-word at 2.0 (#1106 QA).
     */
    @Test
    fun ruleEditor() =
        checkAtBothScales("rule editor") {
            run {
                RuleEditor(
                    draft =
                        RuleDraft(
                            name = "Projects",
                            conditions =
                                listOf(
                                    ConditionDraft(ConditionKind.SUBJECT, "report"),
                                    ConditionDraft(ConditionKind.FROM, ""),
                                ),
                            actions = listOf(ActionDraft(ActionKind.MOVE, folderId = 9)),
                        ),
                    // A 40-character folder name: the menu shows it in full, never clipped (#1050).
                    folders = folders + longFolder,
                    onChange = {},
                    onSave = {},
                    onCancel = {},
                )
            }
        }

    /**
     * #1106 review: a folder name too long for two lines at 2.0 on 320 dp is shown in full in the rule editor's menu,
     * never ellipsized (the menu had a two-line cap).
     */
    @Test
    fun aVeryLongFolderNameIsShownInFullInTheRuleEditor() {
        val name = "Quarterly reports from the regional teams in the northern and southern offices"
        show {
            Box(Modifier.width(320.dp)) {
                RuleEditor(
                    draft =
                        RuleDraft(
                            name = "Projects",
                            conditions = listOf(ConditionDraft(ConditionKind.SUBJECT, "report")),
                            actions = listOf(ActionDraft(ActionKind.MOVE, folderId = 9)),
                        ),
                    folders = folders + longFolder.copy(displayName = name),
                    onChange = {},
                    onSave = {},
                    onCancel = {},
                )
            }
        }
        fontScale = 2f
        compose.waitForIdle()
        val layouts = mutableListOf<TextLayoutResult>()
        compose
            .onNodeWithText(name, substring = true, useUnmergedTree = true)
            .fetchSemanticsNode()
            .config[SemanticsActions.GetTextLayoutResult]
            .action
            ?.invoke(layouts)
        val layout = layouts.single()
        assertTrue("more than two lines: ${layout.lineCount}", layout.lineCount > 2)
        assertFalse("not ellipsized", layout.isLineEllipsized(layout.lineCount - 1))
        assertFalse("not cut off", layout.didOverflowHeight)
    }

    /**
     * #1106 QA round 2: with text typed in a condition, the field kept narrowing to 96 dp and its floating "Contains"
     * label broke mid-word at 2.0. The label is merged into the field, so the screen check above can't see it.
     */
    @Test
    fun aConditionsLabelStaysWholeWithTextInIt() {
        show {
            Box(Modifier.width(320.dp)) {
                RuleEditor(
                    draft =
                        RuleDraft(
                            name = "Projects",
                            conditions = listOf(ConditionDraft(ConditionKind.SUBJECT, "abcd")),
                            actions = listOf(ActionDraft(ActionKind.MARK_READ)),
                        ),
                    folders = folders,
                    onChange = {},
                    onSave = {},
                    onCancel = {},
                )
            }
        }
        fontScale = 2f
        compose.waitForIdle()
        val labels = compose.onAllNodesWithText("Contains", useUnmergedTree = true).fetchSemanticsNodes()
        assertTrue("the floating label is shown", labels.isNotEmpty())
        for (label in labels) {
            val layouts = mutableListOf<TextLayoutResult>()
            label.config[SemanticsActions.GetTextLayoutResult].action?.invoke(layouts)
            assertEquals("no word broken", emptyList<String>(), layouts.flatMap(::brokenWords))
            assertEquals("on one line", 1, layouts.single().lineCount)
        }
    }

    /** #1084: a top bar's title isn't cut off at 2.0 (MailcraneTopBar grows with the font). */
    @Test
    fun about() =
        checkAtBothScales("about") {
            run {
                AboutContent(
                    version = AppVersion(name = "1.0.0-alpha.1", code = 1, commit = "abc1234"),
                    onBack = {},
                    onOpen = {},
                )
            }
        }

    @Test
    fun rules() =
        checkAtBothScales("rules") {
            run {
                RulesList(
                    state = RulesState(loading = false),
                    snackbar = SnackbarHostState(),
                    onBack = {},
                    onAdd = {},
                    onOpen = {},
                    onEnabled = { _, _ -> },
                    onMove = { _, _ -> },
                    accountName = "ana@example.org",
                )
            }
        }

    @Test
    fun compose() =
        checkAtBothScales("compose") {
            run {
                ComposeContent(
                    ComposeUiState(accounts = listOf(AccountSummary(1, "ann@example.org", "Ann")), fromAccountId = 1),
                    ComposeActions(),
                )
            }
        }

    /**
     * #1084, #1106 QA: at 2.0 on a phone (411 dp, as QA's), compose's title "New message" shrinks to fit on one line
     * beside the actions rather than showing as "New mess…".
     */
    @Test
    @Config(qualifiers = "w411dp-h891dp")
    fun theComposeTitleIsShownInFullAtLargeText() {
        fontScale = 2f
        show {
            ComposeContent(
                ComposeUiState(accounts = listOf(AccountSummary(1, "ann@example.org", "Ann")), fromAccountId = 1),
                ComposeActions(),
            )
        }
        val layouts = mutableListOf<TextLayoutResult>()
        compose
            .onNodeWithText("New message", useUnmergedTree = true)
            .fetchSemanticsNode()
            .config[SemanticsActions.GetTextLayoutResult]
            .action
            ?.invoke(layouts)
        val title = layouts.single()
        assertEquals("one line", 1, title.lineCount)
        assertFalse("not shortened", title.isLineEllipsized(0))
        assertFalse("not cut off", title.didOverflowHeight)
        compose.assertAccessible("compose title at 2.0")
    }

    @Test
    fun settings() =
        checkAtBothScales("settings") {
            run { SettingsContent(onBack = {}) }
        }

    /** Each group screen (#774), as the flat list covered its rows before (#873 review). */
    @Test
    fun settingsGroups() {
        var group by mutableStateOf(SETTINGS_GROUPS.first())
        show { SettingsGroupScreen(group, GroupSettings(), GroupSections(), onBack = {}) }
        for (each in SETTINGS_GROUPS + SettingsScreenId.PushWakeUps) {
            group = each
            for (scale in listOf(1f, 2f)) {
                fontScale = scale
                compose.waitForIdle()
                compose.assertAccessible("settings group $each at ${scale}x")
            }
        }
    }

    @Test
    fun manageFolders() =
        checkAtBothScales("manageFolders") {
            run {
                ManageFoldersContent(
                    state = ManageFoldersState(loaded = true, folders = folders, canManage = true),
                    onBack = {},
                    onCreate = {},
                    onRename = {},
                    onMove = {},
                    onDelete = {},
                    onDismiss = {},
                    onConfirmCreate = {},
                    onConfirmRename = {},
                    onConfirmMove = {},
                    onConfirmDelete = {},
                )
            }
        }
}
