package app.mailcrane.a11y

import android.app.Application
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.width
import androidx.compose.material3.SnackbarHostState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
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
import app.mailcrane.core.NO_FILTERS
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
import app.mailcrane.ui.conversation.ConversationContent
import app.mailcrane.ui.folders.FolderDrawer
import app.mailcrane.ui.folders.ManageFoldersContent
import app.mailcrane.ui.folders.ManageFoldersState
import app.mailcrane.ui.folders.ShownAddressLayout
import app.mailcrane.ui.message.MessageContent
import app.mailcrane.ui.message.MessageState
import app.mailcrane.ui.message.ReplyBar
import app.mailcrane.ui.messagelist.MessageListContent
import app.mailcrane.ui.messagelist.MessageListState
import app.mailcrane.ui.search.SearchChipActions
import app.mailcrane.ui.search.SearchChips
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
import java.time.ZonedDateTime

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

    /** #1050, #1361: on a 320 dp screen at 2.0, the reply bar shows icon buttons rather than squeezing a label. */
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
     * #1361: in a bar too narrow for the three labels at 2.0, the reply buttons show only their icons, each one
     * control that reads its whole label. Shown first at 1.0, so a width measured at the old font scale and kept
     * would show here (#1106 review).
     */
    @Test
    fun replyBarShowsIconsInANarrowBarAtLargeText() {
        show { Box(Modifier.width(320.dp)) { ReplyBar(onReply = {}) } }
        compose.waitForIdle()
        fontScale = 2f
        compose.waitForIdle()
        compose.assertAccessible("reply bar at 320 dp", needsHeading = false)
        for (label in replyLabels) {
            val node = compose.onNodeWithContentDescription(label).fetchSemanticsNode()
            assertEquals(label, Role.Button, node.config.getOrNull(SemanticsProperties.Role))
            assertTrue("$label has a long-press", SemanticsActions.OnLongClick in node.config)
        }
        assertEveryButtonReadsItsWholeLabel()
    }

    /** #1361: at 1.0 on a 360 dp phone the bar shows the three labels, as before. */
    @Test
    fun replyBarShowsLabelsAtNormalSize() {
        show { Box(Modifier.width(360.dp)) { ReplyBar(onReply = {}) } }
        compose.waitForIdle()
        compose.assertAccessible("reply bar at 360 dp", needsHeading = false)
        for (label in replyLabels) compose.onNodeWithText(label).assertExists()
        assertEveryButtonReadsItsWholeLabel()
    }

    private val replyLabels: List<String>
        get() {
            val app = ApplicationProvider.getApplicationContext<Application>()
            return listOf(R.string.message_reply, R.string.message_reply_all, R.string.message_forward)
                .map(app::getString)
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

    private val accounts =
        listOf(
            AccountSummary(1, "test@example.org", "Test"),
            AccountSummary(2, "fixtures@example.org", "Fixtures"),
            AccountSummary(3, "a.very.long.mailbox.name@subdomain.example.org", "Long"),
        )

    /**
     * Each address whole at 100 % and 200 % (#1338): on main it was one line, cut with no ellipsis at 200 %. The
     * spec's name; it shows a third account too, with a long address.
     */
    @Test
    fun drawerWithTwoAccounts() =
        checkAtBothScales("drawerWithTwoAccounts") {
            FolderDrawer(
                folders = folders,
                selectedFolderId = 1,
                onSelect = {},
                accounts = accounts,
                currentAccountId = 1,
            )
        }

    private fun addressLayout(email: String): TextLayoutResult =
        compose
            .onNodeWithText(email, useUnmergedTree = true)
            .fetchSemanticsNode()
            .config[ShownAddressLayout]
            .invoke()!!

    /** At 200 % `fixtures@example.org` wraps after its `@` (#1338), not mid-word. */
    @Test
    fun aDrawerAddressAtTwiceTheSizeBreaksAfterItsAt() {
        fontScale = 2f
        show {
            FolderDrawer(
                folders = folders,
                selectedFolderId = 1,
                onSelect = {},
                accounts = accounts,
                currentAccountId = 1,
            )
        }
        val layout = addressLayout("fixtures@example.org")
        assertEquals(2, layout.lineCount)
        assertEquals("fixtures@\u200B".length, layout.getLineEnd(0))
        val long = addressLayout("a.very.long.mailbox.name@subdomain.example.org")
        assertFalse("long address cut", cutOff(long))
        for (i in 0 until long.lineCount) assertFalse("long address line $i ellipsized", long.isLineEllipsized(i))
    }

    /** The Account chip's menu shows each address whole at 200 % (#1338). */
    @Test
    fun searchAccountMenuAtTwiceTheSize() {
        fontScale = 2f
        show { SearchChips(NO_FILTERS, SearchChipActions(accounts = accounts)) }
        compose.onNodeWithTag("chip-account").performSemanticsAction(SemanticsActions.OnClick)
        compose.waitForIdle()
        for (account in accounts) {
            val layout = addressLayout(account.email)
            assertFalse("${account.email} cut", cutOff(layout))
            for (i in 0 until layout.lineCount) {
                assertFalse("${account.email} line $i ellipsized", layout.isLineEllipsized(i))
            }
        }
    }

    private fun conversationMessage(
        id: Long,
        name: String,
    ) = message(id).copy(
        fromName = name,
        fromAddr = name.substringBefore(' ').lowercase() + "@example.org",
        // An earlier year: the conversation shows the date in full, with the time (#1485).
        date = now - 400L * 24 * 3600 - id * 3600,
    )

    /**
     * The conversation with its long dates at 100 % and 200 % (#1485): no text cut off or clipped. It doesn't catch the
     * bug itself, a sender ellipsized to one letter, since an ellipsis counts as on purpose; `MessageRowLargeTextTest`
     * does.
     */
    @Test
    fun conversation() =
        // The title isn't a heading yet: #1743.
        checkAtBothScales("conversation", known = setOf("no heading on the screen")) {
            ConversationContent(
                title = "Train times for the trip",
                messages = listOf(conversationMessage(1, "Frank Example"), conversationMessage(2, "Tess Example")),
                onBack = {},
                onOpenMessage = {},
            )
        }
}
