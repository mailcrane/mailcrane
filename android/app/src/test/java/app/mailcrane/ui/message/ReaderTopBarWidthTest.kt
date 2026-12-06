package app.mailcrane.ui.message

import android.app.Application
import android.content.Context
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.a11y.assertAccessible
import app.mailcrane.core.FolderRole
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.MessageAddress
import app.mailcrane.core.MessageBody
import app.mailcrane.core.MessageDetail
import app.mailcrane.core.Priority
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.time.ZonedDateTime

/**
 * #1458: the reader's top bar keeps Back and every action at 48 dp at any width. What doesn't fit beside Back moves
 * into More, in a fixed order, and every action stays reachable. The widths come from Material's bar: 4 dp + 48 dp
 * Back + n × 48 dp + 4 dp, so six actions need 344 dp.
 */
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB-w411dp-h891dp")
class ReaderTopBarWidthTest {
    @get:Rule
    val compose = createComposeRule()

    private val context: Context = ApplicationProvider.getApplicationContext()

    private fun text(id: Int) = context.getString(id)

    private var fontScale by mutableFloatStateOf(1f)
    private var width by mutableStateOf(411.dp)

    /** Each callback's name, once per call. */
    private val calls = mutableListOf<String>()

    private val folders =
        listOf(
            FolderSummary(1, "INBOX", FolderRole.INBOX, 0u, 0u),
            FolderSummary(3, "Projects", null, 0u, 0u, canChange = true),
        )

    private val detail =
        MessageDetail(
            priority = Priority.NORMAL,
            id = 1,
            folderId = 1,
            from = MessageAddress("Ana", "ana@example.org"),
            to = listOf(MessageAddress("Bob", "bob@example.com")),
            cc = emptyList(),
            date = ZonedDateTime.now().toEpochSecond(),
            subject = "Lunch",
            isSeen = false,
            isFlagged = false,
            body = MessageBody.Plain("See you at noon."),
            attachments = emptyList(),
        )

    /**
     * Every action on: Snooze, Colour flags, Create rule, Share, Print, Mark as read (the message is unread) and folders
     * to move to.
     */
    private val everything =
        MessageActions(
            onArchive = { calls += "archive" },
            onDelete = { calls += "delete" },
            onMarkUnread = { calls += "unread" },
            onMarkRead = { calls += "read" },
            onToggleFlag = { calls += "flag" },
            onMove = { calls += "move $it" },
            onSnooze = { calls += "snooze" },
            onCreateRule = { calls += "rule" },
            onColourFlags = { calls += "colours" },
            onShare = { calls += "share" },
            onPrint = { calls += "print" },
        )

    /** The reader in a box [width] wide, at [fontScale]: the bar measures its own width. */
    private fun showReader() =
        compose.setContent {
            val base = LocalDensity.current
            CompositionLocalProvider(LocalDensity provides Density(base.density, fontScale)) {
                MailcraneTheme {
                    Box(Modifier.width(width)) {
                        MessageContent(
                            state = MessageState.Ready(detail, remoteAllowed = false),
                            onBack = {},
                            onRetry = {},
                            onLoadRemoteImages = {},
                            inlinePart = { null },
                            onOpenLink = {},
                            folders = folders,
                            actions = everything,
                        )
                    }
                }
            }
        }

    /** Just the actions, in a bar [barWidth] wide. */
    private fun showActions(
        barWidth: Dp,
        actions: MessageActions,
        moveTargets: List<FolderSummary> = emptyList(),
        waking: Boolean = false,
        locked: Boolean = false,
    ) = compose.setContent {
        MailcraneTheme {
            Row {
                MessageToolbarActions(
                    flagged = false,
                    moveTargets = moveTargets,
                    actions = actions,
                    barWidth = barWidth,
                    waking = waking,
                    locked = locked,
                )
            }
        }
    }

    private fun inBar(label: String) =
        compose.onAllNodesWithContentDescription(label).fetchSemanticsNodes().isNotEmpty()

    private val more get() = text(R.string.message_more)

    // ---------------------------------------------------------------- touch targets

    private fun everyTargetIs48dpAt(barWidth: Dp) {
        width = barWidth
        showReader()
        for (scale in listOf(1f, 2f)) {
            fontScale = scale
            compose.waitForIdle()
            compose.assertAccessible("reader at $barWidth, ${scale}x", needsHeading = false)
        }
    }

    /** Fails on main: Back gets 20 dp beside six 48 dp actions. */
    @Test
    fun everyTargetIs48dpAt317dp() = everyTargetIs48dpAt(317.dp)

    @Test
    fun everyTargetIs48dpAt280dp() = everyTargetIs48dpAt(280.dp)

    // ---------------------------------------------------------------- every action reachable

    /** Taps [label] in the bar, or in the More menu when it isn't there. */
    private fun tap(label: String) {
        if (inBar(label)) {
            compose.onNodeWithContentDescription(label).performClick()
        } else {
            compose.onNodeWithContentDescription(more).performClick()
            compose.onNodeWithText(label).performClick()
        }
        compose.waitForIdle()
    }

    private fun everyActionIsReachableAt(barWidth: Dp) {
        width = barWidth
        showReader()
        val expected =
            listOf(
                R.string.message_archive to "archive",
                R.string.message_delete to "delete",
                R.string.message_mark_read to "read",
                R.string.message_flag to "flag",
                R.string.message_snooze to "snooze",
                R.string.colour_flags_action to "colours",
                R.string.rules_create_from_message to "rule",
                R.string.message_share to "share",
                R.string.message_print to "print",
            )
        for ((label, call) in expected) {
            calls.clear()
            tap(text(label))
            assertEquals("${text(label)} at $barWidth", listOf(call), calls)
        }
        // Move to… asks for the folder first.
        calls.clear()
        tap(text(R.string.message_move))
        compose.onNodeWithText("Projects").performClick()
        compose.waitForIdle()
        assertEquals("Move to… at $barWidth", listOf("move 3"), calls)
    }

    @Test
    fun everyActionIsReachableAt317dp() = everyActionIsReachableAt(317.dp)

    @Test
    fun everyActionIsReachableAt280dp() = everyActionIsReachableAt(280.dp)

    // ---------------------------------------------------------------- which ones move

    private val fiveIcons =
        listOf(
            R.string.message_archive,
            R.string.message_delete,
            R.string.message_mark_read,
            R.string.message_flag,
            R.string.message_snooze,
        )

    /** A typical phone (411 dp) and exactly enough room (344 dp): nothing moves. Then 343 dp: Snooze moves first. */
    @Test
    fun snoozeIsTheFirstToMoveAndOnlyBelow344dp() {
        showReader()
        for (w in listOf(411.dp, 344.dp)) {
            width = w
            compose.waitForIdle()
            for (label in fiveIcons) assertEquals("${text(label)} in the bar at $w", true, inBar(text(label)))
        }
        // Resized, not shown afresh: the split follows the width (rotation, split screen).
        width = 343.dp
        compose.waitForIdle()
        for (label in fiveIcons - R.string.message_snooze) {
            assertEquals("${text(label)} in the bar at 343 dp", true, inBar(text(label)))
        }
        assertEquals("Snooze in the bar at 343 dp", false, inBar(text(R.string.message_snooze)))
        compose.onNodeWithContentDescription(more).performClick()
        compose.onNodeWithText(text(R.string.message_snooze)).assertIsEnabled()
    }

    // ---------------------------------------------------------------- More

    /** Fails on main: More was there only with folders to move to, so Colour flags couldn't be reached. */
    @Test
    fun colourFlagsAreReachableWithNoFolderToMoveTo() {
        showActions(411.dp, MessageActions(onColourFlags = { calls += "colours" }))
        compose.onNodeWithContentDescription(more).performClick()
        compose.onNodeWithText(text(R.string.colour_flags_action)).performClick()
        assertEquals(listOf("colours"), calls)
    }

    /** #1407: Share and Print are in More, with no folder to move to; each is there only when the screen gives it. */
    @Test
    fun shareAndPrintAreInMoreWhenGiven() {
        showActions(411.dp, MessageActions(onPrint = { calls += "print" }))
        compose.onNodeWithContentDescription(more).performClick()
        compose.onNodeWithText(text(R.string.message_share)).assertDoesNotExist()
        compose.onNodeWithText(text(R.string.message_print)).performClick()
        assertEquals(listOf("print"), calls)
    }

    /** #1407: a body not yet downloaded gives neither, so More has nothing of theirs. */
    @Test
    fun noShareOrPrintWithoutThem() {
        showActions(411.dp, MessageActions(onColourFlags = {}))
        compose.onNodeWithContentDescription(more).performClick()
        compose.onNodeWithText(text(R.string.message_share)).assertDoesNotExist()
        compose.onNodeWithText(text(R.string.message_print)).assertDoesNotExist()
    }

    @Test
    fun nothingForTheMenuMeansNoMoreButton() {
        showActions(411.dp, MessageActions())
        compose.onNodeWithContentDescription(more).assertDoesNotExist()
    }

    /** 104 dp holds Back and one slot: More takes it, and a locked copy's Archive and Delete are off in the menu. */
    @Test
    fun movedActionsKeepTheirEnabledRule() {
        showActions(104.dp, MessageActions(onSnooze = {}), waking = true, locked = true)
        compose.onNodeWithContentDescription(text(R.string.message_archive)).assertDoesNotExist()
        compose.onNodeWithContentDescription(more).performClick()
        compose.onNodeWithText(text(R.string.message_archive)).assertIsNotEnabled()
        compose.onNodeWithText(text(R.string.message_delete)).assertIsNotEnabled()
        compose.onNodeWithText(text(R.string.message_snooze)).assertIsNotEnabled()
        compose.onNodeWithText(text(R.string.message_mark_unread)).assertIsEnabled()
    }

    /** Waking from snooze at 343 dp: Snooze is in the menu, and off there too. */
    @Test
    fun aWakingMessagesSnoozeIsOffInTheMenu() {
        showActions(343.dp, MessageActions(onSnooze = {}), moveTargets = folders, waking = true)
        compose.onNodeWithContentDescription(more).performClick()
        compose.onNodeWithText(text(R.string.message_snooze)).assertIsNotEnabled()
    }

    /** Too narrow for even one slot: More still shows, at full size, holding everything. */
    @Test
    fun aBarTooNarrowForOneSlotStillShowsMore() {
        showActions(60.dp, MessageActions())
        val four =
            listOf(
                R.string.message_archive,
                R.string.message_delete,
                R.string.message_mark_unread,
                R.string.message_flag,
            )
        for (label in four) assertEquals("${text(label)} in the bar at 60 dp", false, inBar(text(label)))
        compose.onNodeWithContentDescription(more).performClick()
        for (label in four) compose.onNodeWithText(text(label)).assertIsEnabled()
    }

    // ---------------------------------------------------------------- the arithmetic

    @Test
    fun slotsAtTheBoundaryWidths() {
        assertEquals(7, toolbarSlots(411.dp))
        assertEquals(6, toolbarSlots(344.dp))
        assertEquals(5, toolbarSlots(343.dp))
        assertEquals(5, toolbarSlots(317.dp))
        assertEquals(4, toolbarSlots(280.dp))
        assertEquals(1, toolbarSlots(104.dp))
        assertEquals(0, toolbarSlots(103.dp))
        assertEquals(0, toolbarSlots(0.dp))
    }

    /** Self-review: at 2.975 (476 dpi), 48 dp rounds to 143 px, so 1167 px holds Back and six actions, not seven. */
    @Test
    fun slotsCountWholePixels() {
        val density = Density(2.975f)
        assertEquals(6, toolbarSlots(with(density) { 1167.toDp() }, density))
        assertEquals(7, toolbarSlots(with(density) { 1168.toDp() }, density))
    }

    private val all = ToolbarItem.entries.toList()

    @Test
    fun theSplitKeepsEverythingWhenItFits() {
        assertEquals(all to emptyList<ToolbarItem>(), splitToolbar(6, all, menuItems = 3))
        // No menu items: no More, so five slots are enough.
        assertEquals(all to emptyList<ToolbarItem>(), splitToolbar(5, all, menuItems = 0))
    }

    @Test
    fun theSplitMovesInPriorityOrder() {
        val (a, d, r, snooze, star) = all
        assertEquals(listOf(a, d, r, star) to listOf(snooze), splitToolbar(5, all, menuItems = 3))
        assertEquals(listOf(a, d, r) to listOf(star, snooze), splitToolbar(4, all, menuItems = 3))
        assertEquals(listOf(a, d, r) to listOf(star, snooze), splitToolbar(4, all, menuItems = 0))
        assertEquals(emptyList<ToolbarItem>() to listOf(a, d, r, star, snooze), splitToolbar(1, all, menuItems = 3))
        assertEquals(emptyList<ToolbarItem>() to listOf(a, d, r, star, snooze), splitToolbar(0, all, menuItems = 0))
        // Without Snooze, the star is the first to go.
        val noSnooze = all - snooze
        assertEquals(listOf(a, d, r) to listOf(star), splitToolbar(4, noSnooze, menuItems = 1))
    }
}
